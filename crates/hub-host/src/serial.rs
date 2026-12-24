//! The NCP on a local serial port: a USB-UART adapter (CP210x, CH9102,
//! FTDI), a board's USB CDC port, or the phase-0 USB bridge of the Thread
//! BR board (`hubctl --serial`).
//!
//! - [`SerialRx`] and [`SerialTx`]: the ZRHP host core's port halves
//!   (`hub_ncp::transport`); [`SerialTx`] applies a host line's rate and
//!   RTS/CTS.
//! - [`EzspPort`]: the EZSP host's transport (`hub_ezsp::Transport`).
//! - [`ZnpPort`]: the ZNP host's transport (`hub_znp::Transport`) on a
//!   [`LinkPort`], with the TI sticks' RTS reset (a bare [`LinkPort`] is
//!   one too, without it: the probe of `auto`).
//! - [`LinkPort`] is also the ZiGate host's transport
//!   (`hub_zigate::Transport`, feature `zigate`): DTR and RTS untouched.
//! - [`BridgeLines`]: a hardware reset through DTR and RTS wired as the
//!   two-transistor auto-reset circuit of ESP boards, which the SONOFF
//!   ZBDongle-E and -P copy: RTS (without DTR) holds the radio in reset,
//!   DTR (without RTS) pulls its boot/BSL pin; both asserted or both
//!   released leave it running.
//! - [`SerialLink`] and [`LinkPort`]: a port that survives its adapter
//!   being unplugged (the Linux daemon). A port that fails (hang-up, EIO,
//!   ENXIO, or read errors for [`ERROR_GRACE`]) is closed and its path
//!   opened again with a growing delay, with the line's last rate and flow
//!   control; meanwhile the ends read nothing and discard what they are
//!   given, as a silent NCP, so the backend's link layer recovers (ZRHP's
//!   ARQ and session resume, ASH's resets) as after an NCP reset.
//! - [`WriteChunk`] and [`write_chunked`]: a frame written in pieces of at
//!   most N bytes, one write(2) each (Linux's cdc-acm sends each as its own
//!   USB transfer): a SEGGER J-Link OB's virtual COM port (the nRF52840 DK)
//!   corrupts or drops host-to-target transfers longer than one 64-byte
//!   USB packet while its mass-storage interface is enabled. `auto` finds
//!   such a port ([`is_jlink_vcom`]).

use std::ffi::OsStr;
use std::fmt;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use hub_ncp::transport::{Line, NcpControl, PortRx, PortTx};
pub use serialport::SerialPort;
use serialport::{ClearBuffer, FlowControl};

/// Flow control on the serial line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Flow {
    /// None.
    #[default]
    None,
    /// RTS/CTS (hardware).
    RtsCts,
    /// XON/XOFF (software; EZSP's ASH escapes both bytes).
    XonXoff,
}

impl Flow {
    /// `none`, `rtscts` (`hardware`, `rts/cts`), `xonxoff` (`software`).
    pub fn parse(s: &str) -> Option<Flow> {
        match s.to_ascii_lowercase().as_str() {
            "none" | "off" | "" => Some(Flow::None),
            "rtscts" | "rts/cts" | "rts-cts" | "hardware" | "hw" => Some(Flow::RtsCts),
            "xonxoff" | "xon/xoff" | "xon-xoff" | "software" | "sw" => Some(Flow::XonXoff),
            _ => None,
        }
    }

    /// Config and API text.
    pub fn as_str(self) -> &'static str {
        match self {
            Flow::None => "none",
            Flow::RtsCts => "rtscts",
            Flow::XonXoff => "xonxoff",
        }
    }

    fn control(self) -> FlowControl {
        match self {
            Flow::None => FlowControl::None,
            Flow::RtsCts => FlowControl::Hardware,
            Flow::XonXoff => FlowControl::Software,
        }
    }
}

/// SEGGER's USB vendor ID: J-Link probes, and the J-Link OB of Nordic's
/// development kits (nRF52840 DK) whose virtual COM port carries the radio.
pub const SEGGER_VID: u16 = 0x1366;
/// What `auto` writes at once to a SEGGER J-Link VCOM: one USB full-speed
/// bulk packet.
pub const JLINK_WRITE_CHUNK: usize = 64;
/// The largest write chunk that can be set.
pub const MAX_WRITE_CHUNK: usize = 4096;
/// In the USB names of SEGGER's probes (`/dev/serial/by-id/usb-SEGGER_J-Link_<serial>-if00`).
const JLINK_NAME: &str = "SEGGER_J-Link";

/// How many bytes of a frame go into one write: `auto`, or a number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WriteChunk {
    /// [`JLINK_WRITE_CHUNK`] on a SEGGER J-Link VCOM (found on Linux
    /// only: [`is_jlink_vcom`]), else whole frames.
    #[default]
    Auto,
    /// At most this many bytes per write (0: a frame in one write).
    Bytes(usize),
}

impl WriteChunk {
    /// `auto`, or 0 to [`MAX_WRITE_CHUNK`] bytes.
    pub fn parse(s: &str) -> Option<WriteChunk> {
        let s = s.trim();
        if s.eq_ignore_ascii_case("auto") {
            return Some(WriteChunk::Auto);
        }
        s.parse()
            .ok()
            .filter(|n| *n <= MAX_WRITE_CHUNK)
            .map(WriteChunk::Bytes)
    }

    /// The bytes per write on the serial device at `path`, and why.
    pub fn resolve(self, path: &str) -> Chunking {
        match self {
            WriteChunk::Bytes(bytes) => Chunking {
                bytes,
                why: "configured",
            },
            WriteChunk::Auto
                if cfg!(target_os = "linux")
                    && is_jlink_vcom(Path::new(path), Path::new("/dev"), Path::new("/sys")) =>
            {
                Chunking {
                    bytes: JLINK_WRITE_CHUNK,
                    why: "SEGGER J-Link VCOM, auto",
                }
            }
            WriteChunk::Auto => Chunking {
                bytes: 0,
                why: "auto",
            },
        }
    }
}

impl fmt::Display for WriteChunk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WriteChunk::Auto => f.write_str("auto"),
            WriteChunk::Bytes(n) => write!(f, "{n}"),
        }
    }
}

/// A [`WriteChunk`] resolved for a port.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chunking {
    /// At most this many bytes per write (0: a frame in one write).
    pub bytes: usize,
    /// How: `configured`, `auto`, `SEGGER J-Link VCOM, auto`.
    pub why: &'static str,
}

/// `write chunk 64 B (SEGGER J-Link VCOM, auto)`, `whole-frame writes (auto)`.
impl fmt::Display for Chunking {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.bytes {
            0 => write!(f, "whole-frame writes ({})", self.why),
            n => write!(f, "write chunk {n} B ({})", self.why),
        }
    }
}

/// Writes `data` in pieces of at most `chunk` bytes, one `write_all` each
/// (0: all of it in one). A piece that fails fails the whole, as a failed
/// write of the whole does (what went out before it stays out).
pub fn write_chunked<W: io::Write + ?Sized>(
    w: &mut W,
    data: &[u8],
    chunk: usize,
) -> io::Result<()> {
    let chunk = if chunk == 0 { data.len().max(1) } else { chunk };
    data.chunks(chunk).try_for_each(|part| w.write_all(part))
}

/// Whether the serial device at `path` is a SEGGER J-Link's virtual COM
/// port: `path`, or one of its `/dev/serial/by-id` aliases, names
/// `SEGGER_J-Link`, or the USB device of its tty has the vendor ID
/// [`SEGGER_VID`] (sysfs). `dev` and `sys` are the roots of `/dev` and
/// `/sys`; what cannot be read counts as no.
pub fn is_jlink_vcom(path: &Path, dev: &Path, sys: &Path) -> bool {
    if path.to_string_lossy().contains(JLINK_NAME) {
        return true;
    }
    let Ok(real) = std::fs::canonicalize(path) else {
        return false;
    };
    let alias = std::fs::read_dir(dev.join("serial/by-id"))
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| {
            e.file_name().to_string_lossy().contains(JLINK_NAME)
                && std::fs::canonicalize(e.path()).is_ok_and(|p| p == real)
        });
    alias || real.file_name().and_then(|tty| usb_vendor(sys, tty)) == Some(SEGGER_VID)
}

/// The vendor ID of the USB device behind the tty `name`: the first
/// `idVendor` above `class/tty/<name>/device` (a USB interface).
fn usb_vendor(sys: &Path, name: &OsStr) -> Option<u16> {
    let root = std::fs::canonicalize(sys).ok()?;
    let mut dir = std::fs::canonicalize(sys.join("class/tty").join(name).join("device")).ok()?;
    while dir.starts_with(&root) && dir != root {
        if let Ok(v) = std::fs::read_to_string(dir.join("idVendor")) {
            return u16::from_str_radix(v.trim(), 16).ok();
        }
        if !dir.pop() {
            break;
        }
    }
    None
}

/// Opens `path` at `baud` with `flow` (reads time out after 50 ms; on
/// Linux the port is opened exclusively).
pub fn open(path: &str, baud: u32, flow: Flow) -> io::Result<Box<dyn SerialPort>> {
    open_with(path, baud, flow.control())
}

fn open_with(path: &str, baud: u32, flow: FlowControl) -> io::Result<Box<dyn SerialPort>> {
    open_watched(path, baud, flow).map(|(p, _)| p)
}

/// A port and, on Unix, its descriptor (watched for a hang-up).
type Opened = (Box<dyn SerialPort>, Option<i32>);

fn open_watched(path: &str, baud: u32, flow: FlowControl) -> io::Result<Opened> {
    let builder = serialport::new(path, baud)
        .flow_control(flow)
        .timeout(Duration::from_millis(50));
    let err = |e: serialport::Error| {
        let what = format!("{path}: {e}");
        io::Error::new(io::Error::from(e).kind(), what)
    };
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        let port = builder.open_native().map_err(err)?;
        let fd = port.as_raw_fd();
        Ok((Box::new(port), Some(fd)))
    }
    #[cfg(not(unix))]
    {
        Ok((builder.open().map_err(err)?, None))
    }
}

/// Whether the descriptor `fd` reports a hang-up or an error (a USB adapter
/// unplugged), without reading.
#[cfg(unix)]
fn hung_up(fd: i32) -> bool {
    // POLLIN asked too: some systems (macOS) report a hang-up only with it.
    let mut p = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: one pollfd on a descriptor the caller keeps open; no wait.
    let n = unsafe { libc::poll(&mut p, 1, 0) };
    n > 0 && p.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0
}

#[cfg(not(unix))]
fn hung_up(_: i32) -> bool {
    false
}

/// Another handle on the same port (its own file descriptor).
pub fn clone(port: &dyn SerialPort) -> io::Result<Box<dyn SerialPort>> {
    port.try_clone().map_err(io::Error::other)
}

fn read_timeout(port: &mut dyn SerialPort, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
    port.set_timeout(timeout).map_err(io::Error::other)?;
    match port.read(buf) {
        Ok(n) => Ok(n),
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
            ) =>
        {
            Ok(0)
        }
        Err(e) => Err(e),
    }
}

/// The ZRHP host core's receive half.
pub struct SerialRx(pub Box<dyn SerialPort>);

/// The ZRHP host core's transmit half: the port and its write chunk (bytes
/// per write, 0: a frame in one write; [`write_chunked`]).
pub struct SerialTx(pub Box<dyn SerialPort>, pub usize);

impl PortRx for SerialRx {
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        read_timeout(&mut *self.0, buf, timeout)
    }
    fn clear_input(&mut self) -> io::Result<()> {
        self.0.clear(ClearBuffer::Input).map_err(io::Error::other)
    }
}

/// Switches `port` to `line`'s rate and flow control. A line without flow
/// control leaves XON/XOFF alone (the ZRHP lines name RTS/CTS only; a USB
/// bridge owns its own).
fn apply_line(port: &mut dyn SerialPort, line: Line) -> io::Result<()> {
    if port.baud_rate().ok() != Some(line.baud) {
        port.set_baud_rate(line.baud).map_err(io::Error::other)?;
    }
    let want = line_flow(line);
    let have = port.flow_control().ok();
    if have != Some(want) && (line.flow || have == Some(FlowControl::Hardware)) {
        port.set_flow_control(want).map_err(io::Error::other)?;
    }
    Ok(())
}

fn line_flow(line: Line) -> FlowControl {
    if line.flow {
        FlowControl::Hardware
    } else {
        FlowControl::None
    }
}

impl PortTx for SerialTx {
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        write_chunked(&mut self.0, data, self.1)
    }
    fn set_line(&mut self, line: Line) -> io::Result<()> {
        apply_line(&mut *self.0, line)
    }
    /// The UART's rate paces the link (spec 5.6).
    fn line_rate(&self, line: Line) -> u32 {
        line.baud
    }
}

/// The EZSP host's transport on a serial port, and its write chunk (as
/// [`SerialTx`]'s).
pub struct EzspPort(pub Box<dyn SerialPort>, pub usize);

impl hub_ezsp::Transport for EzspPort {
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        write_chunked(&mut self.0, data, self.1)?;
        io::Write::flush(&mut self.0)
    }
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        read_timeout(&mut *self.0, buf, timeout)
    }
    fn discard_input(&mut self) -> io::Result<()> {
        self.0.clear(ClearBuffer::Input).map_err(io::Error::other)
    }
}

/// Reset and boot lines through DTR/RTS (the module docs).
pub struct BridgeLines(pub Box<dyn SerialPort>);

impl BridgeLines {
    fn set(&mut self, dtr: bool, rts: bool) -> io::Result<()> {
        self.0
            .write_data_terminal_ready(dtr)
            .map_err(io::Error::other)?;
        self.0.write_request_to_send(rts).map_err(io::Error::other)
    }
}

impl NcpControl for BridgeLines {
    fn reset(&mut self) -> io::Result<()> {
        // Reset low = RTS && !DTR; both asserted = run.
        self.set(false, true)?;
        std::thread::sleep(Duration::from_millis(100));
        self.set(true, true)
    }
    fn enter_rom_loader(&mut self) -> io::Result<()> {
        // esptool's classic reset: reset low, then boot low while reset rises.
        self.set(false, true)?;
        std::thread::sleep(Duration::from_millis(100));
        self.set(true, false)?;
        std::thread::sleep(Duration::from_millis(50));
        self.set(false, false)
    }
}

/// Read or write errors that last this long end the port (errors that name
/// a hang-up or a missing device end it at once).
pub const ERROR_GRACE: Duration = Duration::from_secs(5);
/// How often an open port is looked at for a hang-up (a backend that waits
/// before its next attempt reads nothing meanwhile).
const WATCH: Duration = Duration::from_secs(1);
/// Delays between attempts to open a lost port again.
const REOPEN_MIN: Duration = Duration::from_millis(250);
const REOPEN_MAX: Duration = Duration::from_secs(5);
/// A write (each piece of a chunked frame) that cannot complete within
/// this fails (RTS/CTS held).
const WRITE_TIMEOUT: Duration = Duration::from_secs(1);

/// Whether `e` says the device is gone: a hang-up (the adapter unplugged),
/// no such device, an I/O error. (serialport reports most errnos by their
/// text only.)
fn gone(e: &io::Error) -> bool {
    if matches!(
        e.kind(),
        io::ErrorKind::BrokenPipe | io::ErrorKind::NotFound | io::ErrorKind::NotConnected
    ) {
        return true;
    }
    if let Some(n) = e.raw_os_error() {
        return [libc::EIO, libc::ENXIO, libc::ENODEV, libc::EBADF].contains(&n);
    }
    let text = e.to_string();
    [
        "I/O error",
        "Input/output error",
        "No such device",
        "Bad file descriptor",
    ]
    .iter()
    .any(|t| text.contains(t))
}

fn quiet(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
    )
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

struct State {
    /// The open port (`None`: lost) and its descriptor.
    port: Option<Box<dyn SerialPort>>,
    fd: Option<i32>,
    /// The line's rate and flow control, applied again at a reopen.
    baud: u32,
    flow: FlowControl,
    lost_at: Option<Instant>,
    last_error: Option<String>,
    /// Successful opens (the first included).
    opens: u32,
}

/// Opens the path at a rate with flow control (tests open other ports).
type Opener = Box<dyn Fn(&str, u32, FlowControl) -> io::Result<Opened> + Send + Sync>;

struct Shared {
    path: String,
    reopen: bool,
    opener: Opener,
    /// Changes at every loss and every open: an end holding a handle of
    /// another generation drops it.
    generation: AtomicU32,
    state: Mutex<State>,
    changed: Condvar,
    stop: AtomicBool,
    /// Bytes per write (0: a frame in one write).
    write_chunk: AtomicUsize,
}

impl Shared {
    /// The port of `generation` failed (`why`): closed, and opened again
    /// unless the link does not reopen.
    fn lost(&self, generation: u32, why: &str) {
        let mut st = lock(&self.state);
        if self.generation.load(Ordering::Acquire) != generation || st.port.is_none() {
            return;
        }
        st.port = None;
        st.fd = None;
        st.lost_at = Some(Instant::now());
        st.last_error = Some(why.to_string());
        self.generation.fetch_add(1, Ordering::AcqRel);
        if self.reopen {
            log::warn!("radio {}: lost ({why}); opening it again", self.path);
        } else {
            log::error!("radio {}: lost ({why})", self.path);
        }
        self.changed.notify_all();
    }

    /// Waits up to `timeout` for an open port.
    fn wait_open(&self, timeout: Duration) {
        let st = lock(&self.state);
        let _ = self
            .changed
            .wait_timeout_while(st, timeout, |s| {
                s.port.is_none() && !self.stop.load(Ordering::Acquire)
            })
            .unwrap_or_else(|p| p.into_inner());
    }
}

/// What [`SerialLink::status`] reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkStatus {
    /// The port is open.
    pub connected: bool,
    /// Since when the port is lost.
    pub lost_for: Option<Duration>,
    /// Opens after the first.
    pub reopens: u32,
    /// Why the port was lost last.
    pub last_error: Option<String>,
}

/// A serial port opened again after it fails (see the module docs).
/// Cheap to clone; every clone is the same link.
#[derive(Clone)]
pub struct SerialLink(Arc<Shared>);

impl SerialLink {
    /// Opens `path` (an error if it cannot be opened now); `reopen`: open
    /// it again after it fails, else it stays lost.
    pub fn open(path: &str, baud: u32, flow: Flow, reopen: bool) -> io::Result<SerialLink> {
        Self::open_by(path, baud, flow.control(), reopen, Box::new(open_watched))
    }

    fn open_by(
        path: &str,
        baud: u32,
        flow: FlowControl,
        reopen: bool,
        opener: Opener,
    ) -> io::Result<SerialLink> {
        let (port, fd) = opener(path, baud, flow)?;
        let sh = Arc::new(Shared {
            path: path.to_string(),
            reopen,
            opener,
            generation: AtomicU32::new(0),
            state: Mutex::new(State {
                port: Some(port),
                fd,
                baud,
                flow,
                lost_at: None,
                last_error: None,
                opens: 1,
            }),
            changed: Condvar::new(),
            stop: AtomicBool::new(false),
            write_chunk: AtomicUsize::new(0),
        });
        let worker = sh.clone();
        std::thread::Builder::new()
            .name("serial-link".into())
            .spawn(move || watch(&worker))?;
        Ok(SerialLink(sh))
    }

    /// The configured path.
    pub fn path(&self) -> &str {
        &self.0.path
    }

    /// Every end writes at most `bytes` of a frame at once from now on (0,
    /// the default: a frame in one write; [`write_chunked`]).
    pub fn set_write_chunk(&self, bytes: usize) {
        self.0.write_chunk.store(bytes, Ordering::Relaxed);
    }

    /// Bytes per write (0: a frame in one write).
    pub fn write_chunk(&self) -> usize {
        self.0.write_chunk.load(Ordering::Relaxed)
    }

    /// A backend's end of the port (each keeps its own handle).
    pub fn port(&self) -> LinkPort {
        LinkPort {
            link: self.0.clone(),
            cur: None,
            failing_since: None,
        }
    }

    /// How long the port has been lost (`None`: open).
    pub fn lost_for(&self) -> Option<Duration> {
        lock(&self.0.state).lost_at.map(|t| t.elapsed())
    }

    /// The link now.
    pub fn status(&self) -> LinkStatus {
        let st = lock(&self.0.state);
        LinkStatus {
            connected: st.port.is_some(),
            lost_for: st.lost_at.map(|t| t.elapsed()),
            reopens: st.opens.saturating_sub(1),
            last_error: st.last_error.clone(),
        }
    }

    /// Waits up to `timeout` for the port to be open.
    pub fn wait_open(&self, timeout: Duration) -> bool {
        self.0.wait_open(timeout);
        lock(&self.0.state).port.is_some()
    }

    /// Closes the port and stops reopening it.
    pub fn stop(&self) {
        self.0.stop.store(true, Ordering::Release);
        let mut st = lock(&self.0.state);
        st.port = None;
        st.fd = None;
        self.0.generation.fetch_add(1, Ordering::AcqRel);
        self.0.changed.notify_all();
    }
}

/// The link's thread: while the port is open, looks for a hang-up; once it
/// is lost, opens its path again (unless the link does not reopen).
fn watch(sh: &Shared) {
    let stopped = || sh.stop.load(Ordering::Acquire);
    loop {
        {
            let mut st = lock(&sh.state);
            while st.port.is_some() && !stopped() {
                st = sh
                    .changed
                    .wait_timeout(st, WATCH)
                    .unwrap_or_else(|p| p.into_inner())
                    .0;
                if let Some(fd) = st.fd
                    && st.port.is_some()
                    && hung_up(fd)
                {
                    let generation = sh.generation.load(Ordering::Acquire);
                    drop(st);
                    sh.lost(generation, "hung up");
                    st = lock(&sh.state);
                }
            }
            if !sh.reopen {
                while !stopped() {
                    st = sh.changed.wait(st).unwrap_or_else(|p| p.into_inner());
                }
            }
        }
        if stopped() {
            return;
        }
        reopen(sh);
    }
}

/// Opens the lost port's path again, with a growing delay, until it opens
/// or the link stops.
fn reopen(sh: &Shared) {
    let mut delay = REOPEN_MIN;
    let mut failures = 0u32;
    loop {
        // Let the ends close their handles of the lost port first.
        let (baud, flow) = {
            let st = lock(&sh.state);
            let st = sh
                .changed
                .wait_timeout_while(st, delay, |_| !sh.stop.load(Ordering::Acquire))
                .unwrap_or_else(|p| p.into_inner())
                .0;
            (st.baud, st.flow)
        };
        if sh.stop.load(Ordering::Acquire) {
            return;
        }
        match (sh.opener)(&sh.path, baud, flow) {
            Ok((port, fd)) => {
                let mut st = lock(&sh.state);
                if sh.stop.load(Ordering::Acquire) {
                    return;
                }
                let gone_for = st.lost_at.take().map_or(Duration::ZERO, |t| t.elapsed());
                st.port = Some(port);
                st.fd = fd;
                st.opens += 1;
                sh.generation.fetch_add(1, Ordering::AcqRel);
                log::info!(
                    "radio {}: open again after {:.1} s ({baud} Bd)",
                    sh.path,
                    gone_for.as_secs_f32()
                );
                sh.changed.notify_all();
                return;
            }
            Err(e) => {
                failures += 1;
                // The first failure, then every 20th: a radio that stays
                // away does not fill the log.
                if failures % 20 == 1 {
                    log::warn!("radio {}: {e} (retrying)", sh.path);
                }
                lock(&sh.state).last_error = Some(e.to_string());
                delay = (delay * 2).min(REOPEN_MAX);
            }
        }
    }
}

/// One backend's end of a [`SerialLink`]: the ZRHP host core's receive or
/// transmit half, the EZSP host's transport, the DTR/RTS reset lines.
pub struct LinkPort {
    link: Arc<Shared>,
    /// A handle of the current port and its generation.
    cur: Option<(Box<dyn SerialPort>, u32)>,
    /// Since when this end's reads or writes fail.
    failing_since: Option<Instant>,
}

impl LinkPort {
    /// The handle of the current port; `None` while it is lost.
    fn refresh(&mut self) -> Option<u32> {
        let generation = self.link.generation.load(Ordering::Acquire);
        if let Some((_, g)) = &self.cur
            && *g == generation
        {
            return Some(generation);
        }
        self.cur = None;
        self.failing_since = None;
        let st = lock(&self.link.state);
        let generation = self.link.generation.load(Ordering::Acquire);
        let cloned = st.port.as_ref()?.try_clone();
        drop(st);
        match cloned {
            Ok(p) => {
                self.cur = Some((p, generation));
                Some(generation)
            }
            Err(e) => {
                self.link.lost(generation, &format!("a second handle: {e}"));
                None
            }
        }
    }

    /// A read or a write of `generation` failed with `e`.
    fn failed(&mut self, generation: u32, e: &io::Error) {
        if gone(e) {
            self.link.lost(generation, &e.to_string());
            return;
        }
        let since = *self.failing_since.get_or_insert_with(Instant::now);
        if since.elapsed() >= ERROR_GRACE {
            self.link
                .lost(generation, &format!("{e} for {} s", ERROR_GRACE.as_secs()));
        }
    }

    /// Waits up to `timeout` for bytes; `Ok(0)` on timeout and while the
    /// port is lost (never an error).
    pub fn recv(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        let Some(generation) = self.refresh() else {
            self.link.wait_open(timeout);
            return Ok(0);
        };
        let Some((port, _)) = self.cur.as_mut() else {
            return Ok(0);
        };
        let r = port
            .set_timeout(timeout)
            .map_err(io::Error::from)
            .and_then(|()| port.read(buf));
        match r {
            Ok(0) => {
                // Readable and nothing to read: the end of the file (a
                // hang-up without its poll flag).
                self.failed(
                    generation,
                    &io::Error::new(io::ErrorKind::UnexpectedEof, "end of file"),
                );
                std::thread::sleep(timeout.min(Duration::from_millis(50)));
                Ok(0)
            }
            Ok(n) => {
                self.failing_since = None;
                Ok(n)
            }
            Err(e) if quiet(&e) => {
                self.failing_since = None;
                Ok(0)
            }
            Err(e) => {
                self.failed(generation, &e);
                // An error returned at once is not a reason to spin.
                std::thread::sleep(timeout.min(Duration::from_millis(50)));
                Ok(0)
            }
        }
    }

    /// Sends every byte, in the link's write chunks; while the port is
    /// lost, or when a write fails, the bytes are discarded.
    pub fn send(&mut self, data: &[u8]) -> io::Result<()> {
        let Some(generation) = self.refresh() else {
            return Ok(());
        };
        let chunk = self.link.write_chunk.load(Ordering::Relaxed);
        let Some((port, _)) = self.cur.as_mut() else {
            return Ok(());
        };
        // No flush (tcdrain): it waits for the line without a timeout, and a
        // radio that holds CTS would hold this end with it.
        let r = port
            .set_timeout(WRITE_TIMEOUT)
            .map_err(io::Error::from)
            .and_then(|()| write_chunked(port, data, chunk));
        match r {
            Ok(()) => self.failing_since = None,
            Err(e) => self.failed(generation, &e),
        }
        Ok(())
    }

    /// Discards what arrived and was not read yet.
    pub fn clear(&mut self) {
        if self.refresh().is_some()
            && let Some((port, _)) = self.cur.as_mut()
        {
            let _ = port.clear(ClearBuffer::Input);
        }
    }

    /// The link.
    pub fn link(&self) -> SerialLink {
        SerialLink(self.link.clone())
    }

    /// Sets DTR and RTS (`true`: asserted) on the current port.
    pub fn lines(&mut self, dtr: bool, rts: bool) -> io::Result<()> {
        let generation = self
            .refresh()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "the port is lost"))?;
        let Some((port, _)) = self.cur.as_mut() else {
            return Ok(());
        };
        let r = port
            .write_data_terminal_ready(dtr)
            .and_then(|()| port.write_request_to_send(rts))
            .map_err(io::Error::from);
        if let Err(e) = &r {
            self.failed(generation, e);
        }
        r
    }
}

impl PortRx for LinkPort {
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        self.recv(buf, timeout)
    }
    fn clear_input(&mut self) -> io::Result<()> {
        self.clear();
        Ok(())
    }
}

impl PortTx for LinkPort {
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        self.send(data)
    }
    fn set_line(&mut self, line: Line) -> io::Result<()> {
        {
            // What a reopen applies; as `apply_line`, a line without flow
            // control leaves XON/XOFF alone.
            let mut st = lock(&self.link.state);
            st.baud = line.baud;
            if line.flow || st.flow == FlowControl::Hardware {
                st.flow = line_flow(line);
            }
        }
        if self.refresh().is_none() {
            return Ok(());
        }
        match self.cur.as_mut() {
            Some((port, _)) => apply_line(&mut **port, line),
            None => Ok(()),
        }
    }
    fn line_rate(&self, line: Line) -> u32 {
        line.baud
    }
}

impl hub_ezsp::Transport for LinkPort {
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        self.send(data)
    }
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        self.recv(buf, timeout)
    }
    fn discard_input(&mut self) -> io::Result<()> {
        self.clear();
        Ok(())
    }
}

/// The port as it is, for the ZNP probe of `auto` (`hub_app::backend::
/// select::probe_znp`): DTR and RTS untouched, no reset line. The backend
/// runs on a [`ZnpPort`].
impl hub_znp::Transport for LinkPort {
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        self.send(data)
    }
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        self.recv(buf, timeout)
    }
    fn discard_input(&mut self) -> io::Result<()> {
        self.clear();
        Ok(())
    }
}

/// The ZiGate host's transport: the port as it is (DTR and RTS untouched;
/// the backend resets the radio with `0x0011`).
#[cfg(feature = "zigate")]
impl hub_zigate::Transport for LinkPort {
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        self.send(data)
    }
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        self.recv(buf, timeout)
    }
    fn discard_input(&mut self) -> io::Result<()> {
        self.clear();
        Ok(())
    }
}

/// The ZNP host's transport (`hub_znp::Transport`) on a [`LinkPort`]: a TI
/// Z-Stack coordinator stick. `reset`: its hardware reset is RTS, wired to
/// RESET as on the TI ROM bootloader's sticks (the SONOFF ZBDongle-P), with
/// DTR (the bootloader's backdoor pin) released, so the application
/// starts: zigpy-znp's and zigbee-herdsman's sequence, 150 ms steps.
pub struct ZnpPort {
    port: LinkPort,
    reset: bool,
}

impl ZnpPort {
    /// The transport on `port`; DTR and RTS are released at once (an
    /// asserted DTR at a reset enters the ROM bootloader).
    pub fn new(mut port: LinkPort, reset: bool) -> ZnpPort {
        if let Err(e) = port.lines(false, false) {
            log::warn!("radio: DTR/RTS: {e}");
        }
        ZnpPort { port, reset }
    }
}

impl hub_znp::Transport for ZnpPort {
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        self.port.send(data)
    }
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        self.port.recv(buf, timeout)
    }
    fn discard_input(&mut self) -> io::Result<()> {
        self.port.clear();
        Ok(())
    }
    fn reset_radio(&mut self) -> io::Result<bool> {
        if !self.reset {
            return Ok(false);
        }
        for rts in [false, true, false] {
            self.port.lines(false, rts)?;
            std::thread::sleep(Duration::from_millis(150));
        }
        Ok(true)
    }
}

/// DTR/RTS as [`BridgeLines`], on the current port.
impl NcpControl for LinkPort {
    fn reset(&mut self) -> io::Result<()> {
        self.lines(false, true)?;
        std::thread::sleep(Duration::from_millis(100));
        self.lines(true, true)
    }
    fn enter_rom_loader(&mut self) -> io::Result<()> {
        self.lines(false, true)?;
        std::thread::sleep(Duration::from_millis(100));
        self.lines(true, false)?;
        std::thread::sleep(Duration::from_millis(50));
        self.lines(false, false)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use serialport::TTYPort;

    /// A pseudo-terminal's slave "plugged in" behind the link's path; the
    /// test keeps the master end.
    type Socket = Arc<Mutex<Option<TTYPort>>>;

    fn link(reopen: bool) -> (SerialLink, Socket, TTYPort) {
        let socket: Socket = Arc::new(Mutex::new(None));
        let (master, slave) = TTYPort::pair().unwrap();
        *socket.lock().unwrap() = Some(slave);
        let s = socket.clone();
        let opener: Opener = Box::new(move |path, _, _| {
            use std::os::fd::AsRawFd;
            s.lock()
                .unwrap()
                .take()
                .map(|p| {
                    let fd = p.as_raw_fd();
                    (Box::new(p) as Box<dyn SerialPort>, Some(fd))
                })
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::NotFound, format!("{path}: no device"))
                })
        });
        let link =
            SerialLink::open_by("/dev/test", 115_200, FlowControl::None, reopen, opener).unwrap();
        (link, socket, master)
    }

    fn recv_exact(p: &mut LinkPort, n: usize) -> Vec<u8> {
        let mut out = Vec::new();
        let until = Instant::now() + Duration::from_secs(5);
        while out.len() < n && Instant::now() < until {
            let mut b = [0u8; 64];
            let got = p.recv(&mut b, Duration::from_millis(50)).unwrap();
            out.extend_from_slice(&b[..got]);
        }
        out
    }

    fn master_read(m: &mut TTYPort, n: usize) -> Vec<u8> {
        let mut out = vec![0u8; n];
        m.set_timeout(Duration::from_secs(5)).unwrap();
        io::Read::read_exact(m, &mut out).unwrap();
        out
    }

    fn wait_lost(link: &SerialLink, rx: &mut LinkPort) {
        let until = Instant::now() + Duration::from_secs(5);
        while link.lost_for().is_none() {
            assert!(Instant::now() < until, "the hang-up was not noticed");
            let mut b = [0u8; 16];
            assert_eq!(rx.recv(&mut b, Duration::from_millis(50)).unwrap(), 0);
        }
    }

    #[test]
    fn a_hung_up_port_is_opened_again_once_it_is_back() {
        let (link, socket, mut m1) = link(true);
        let (mut rx, mut tx) = (link.port(), link.port());
        io::Write::write_all(&mut m1, b"ping").unwrap();
        assert_eq!(recv_exact(&mut rx, 4), b"ping");
        tx.send(b"pong").unwrap();
        assert_eq!(master_read(&mut m1, 4), b"pong");

        // Unplugged: the port hangs up, nothing is behind the path.
        drop(m1);
        wait_lost(&link, &mut rx);
        tx.send(b"lost").unwrap();
        let mut b = [0u8; 16];
        assert_eq!(rx.recv(&mut b, Duration::from_millis(600)).unwrap(), 0);
        let st = link.status();
        assert!(!st.connected && st.lost_for.unwrap() >= Duration::from_millis(500));
        assert!(st.last_error.unwrap().contains("no device"));

        // Plugged in again: the same ends carry the new port.
        let (mut m2, slave) = TTYPort::pair().unwrap();
        *socket.lock().unwrap() = Some(slave);
        assert!(link.wait_open(Duration::from_secs(10)), "not opened again");
        let st = link.status();
        assert_eq!((st.connected, st.reopens, st.lost_for), (true, 1, None));
        io::Write::write_all(&mut m2, b"back").unwrap();
        assert_eq!(recv_exact(&mut rx, 4), b"back");
        tx.send(b"next").unwrap();
        assert_eq!(master_read(&mut m2, 4), b"next");
        link.stop();
    }

    #[test]
    fn a_hang_up_is_noticed_without_reads() {
        let (link, _socket, m) = link(true);
        let _idle = link.port();
        drop(m);
        let until = Instant::now() + Duration::from_secs(5);
        while link.lost_for().is_none() {
            assert!(Instant::now() < until, "the hang-up was not noticed");
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(link.status().last_error.as_deref(), Some("hung up"));
        link.stop();
    }

    #[test]
    fn without_reopen_a_lost_port_stays_lost() {
        let (link, socket, m) = link(false);
        let mut rx = link.port();
        drop(m);
        wait_lost(&link, &mut rx);
        *socket.lock().unwrap() = Some(TTYPort::pair().unwrap().1);
        std::thread::sleep(Duration::from_millis(800));
        let st = link.status();
        assert_eq!((st.connected, st.reopens), (false, 0));
    }

    #[test]
    fn errors_that_name_a_gone_device() {
        for e in [
            io::Error::new(io::ErrorKind::BrokenPipe, "Broken pipe"),
            io::Error::other("I/O error"),
            io::Error::from_raw_os_error(libc::ENXIO),
            io::Error::new(io::ErrorKind::NotFound, "No such device"),
        ] {
            assert!(gone(&e), "{e}");
        }
        assert!(!gone(&io::Error::other("Resource temporarily unavailable")));
        assert!(!gone(&io::Error::new(
            io::ErrorKind::TimedOut,
            "Operation timed out"
        )));
    }
}

#[cfg(test)]
mod chunk_tests {
    use super::*;
    use serialport::{DataBits, Parity, StopBits};

    /// A port that records the size of every write (shared by its clones);
    /// the write at index `fail_at` fails as a timed-out one.
    #[derive(Clone, Default)]
    struct Recorder {
        writes: Arc<Mutex<Vec<usize>>>,
        fail_at: Option<usize>,
    }

    impl Recorder {
        fn writes(&self) -> Vec<usize> {
            std::mem::take(&mut *self.writes.lock().unwrap())
        }
    }

    impl io::Write for Recorder {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let mut w = self.writes.lock().unwrap();
            if self.fail_at == Some(w.len()) {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "timed out"));
            }
            w.push(buf.len());
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl io::Read for Recorder {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::ErrorKind::TimedOut.into())
        }
    }

    impl SerialPort for Recorder {
        fn name(&self) -> Option<String> {
            None
        }
        fn baud_rate(&self) -> serialport::Result<u32> {
            Ok(1_000_000)
        }
        fn data_bits(&self) -> serialport::Result<DataBits> {
            Ok(DataBits::Eight)
        }
        fn flow_control(&self) -> serialport::Result<FlowControl> {
            Ok(FlowControl::None)
        }
        fn parity(&self) -> serialport::Result<Parity> {
            Ok(Parity::None)
        }
        fn stop_bits(&self) -> serialport::Result<StopBits> {
            Ok(StopBits::One)
        }
        fn timeout(&self) -> Duration {
            WRITE_TIMEOUT
        }
        fn set_baud_rate(&mut self, _: u32) -> serialport::Result<()> {
            Ok(())
        }
        fn set_data_bits(&mut self, _: DataBits) -> serialport::Result<()> {
            Ok(())
        }
        fn set_flow_control(&mut self, _: FlowControl) -> serialport::Result<()> {
            Ok(())
        }
        fn set_parity(&mut self, _: Parity) -> serialport::Result<()> {
            Ok(())
        }
        fn set_stop_bits(&mut self, _: StopBits) -> serialport::Result<()> {
            Ok(())
        }
        fn set_timeout(&mut self, _: Duration) -> serialport::Result<()> {
            Ok(())
        }
        fn write_request_to_send(&mut self, _: bool) -> serialport::Result<()> {
            Ok(())
        }
        fn write_data_terminal_ready(&mut self, _: bool) -> serialport::Result<()> {
            Ok(())
        }
        fn read_clear_to_send(&mut self) -> serialport::Result<bool> {
            Ok(true)
        }
        fn read_data_set_ready(&mut self) -> serialport::Result<bool> {
            Ok(true)
        }
        fn read_ring_indicator(&mut self) -> serialport::Result<bool> {
            Ok(false)
        }
        fn read_carrier_detect(&mut self) -> serialport::Result<bool> {
            Ok(true)
        }
        fn bytes_to_read(&self) -> serialport::Result<u32> {
            Ok(0)
        }
        fn bytes_to_write(&self) -> serialport::Result<u32> {
            Ok(0)
        }
        fn clear(&self, _: ClearBuffer) -> serialport::Result<()> {
            Ok(())
        }
        fn try_clone(&self) -> serialport::Result<Box<dyn SerialPort>> {
            Ok(Box::new(self.clone()))
        }
        fn set_break(&self) -> serialport::Result<()> {
            Ok(())
        }
        fn clear_break(&self) -> serialport::Result<()> {
            Ok(())
        }
    }

    const FRAMES: [usize; 4] = [1, 64, 65, 300];

    /// The writes of each of [`FRAMES`] through `send`.
    fn sizes(rec: &Recorder, mut send: impl FnMut(&[u8])) -> Vec<Vec<usize>> {
        FRAMES
            .iter()
            .map(|n| {
                send(&vec![0x5A; *n]);
                rec.writes()
            })
            .collect()
    }

    const IN_64: [&[usize]; 4] = [&[1], &[64], &[64, 1], &[64, 64, 64, 64, 44]];
    const WHOLE: [&[usize]; 4] = [&[1], &[64], &[65], &[300]];

    #[test]
    fn frames_are_written_in_chunks() {
        let rec = Recorder::default();
        for (chunk, want) in [(64, IN_64), (0, WHOLE)] {
            let got = sizes(&rec, |f| write_chunked(&mut rec.clone(), f, chunk).unwrap());
            assert_eq!(got, want, "chunk {chunk}");
            let mut tx = SerialTx(Box::new(rec.clone()), chunk);
            let got = sizes(&rec, |f| PortTx::write_all(&mut tx, f).unwrap());
            assert_eq!(got, want, "SerialTx, chunk {chunk}");
            let mut ezsp = EzspPort(Box::new(rec.clone()), chunk);
            let got = sizes(&rec, |f| {
                hub_ezsp::Transport::write_all(&mut ezsp, f).unwrap()
            });
            assert_eq!(got, want, "EzspPort, chunk {chunk}");
        }
    }

    #[test]
    fn a_link_writes_in_its_chunks() {
        let rec = Recorder::default();
        let port = rec.clone();
        let opener: Opener = Box::new(move |_, _, _| Ok((Box::new(port.clone()), None)));
        let link = SerialLink::open_by("/dev/ttyACM0", 1_000_000, FlowControl::None, true, opener)
            .unwrap();
        let mut tx = link.port();
        assert_eq!(link.write_chunk(), 0);
        assert_eq!(sizes(&rec, |f| tx.send(f).unwrap()), WHOLE);
        link.set_write_chunk(64);
        assert_eq!(sizes(&rec, |f| tx.send(f).unwrap()), IN_64);
        link.stop();
    }

    #[test]
    fn a_failed_piece_fails_the_frame() {
        let mut rec = Recorder {
            fail_at: Some(2),
            ..Default::default()
        };
        let e = write_chunked(&mut rec, &[0; 300], 64).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::TimedOut);
        assert_eq!(rec.writes(), [64, 64], "nothing after the failed piece");
        // Whole, the same frame fails at its first write.
        let mut rec = Recorder {
            fail_at: Some(0),
            ..Default::default()
        };
        assert!(write_chunked(&mut rec, &[0; 300], 0).is_err());
        assert!(rec.writes().is_empty());
    }

    #[test]
    fn write_chunk_settings() {
        assert_eq!(WriteChunk::parse("auto"), Some(WriteChunk::Auto));
        assert_eq!(WriteChunk::parse(" AUTO "), Some(WriteChunk::Auto));
        assert_eq!(WriteChunk::parse("0"), Some(WriteChunk::Bytes(0)));
        assert_eq!(WriteChunk::parse("64"), Some(WriteChunk::Bytes(64)));
        for bad in ["", "-1", "64B", "4097", "on"] {
            assert_eq!(WriteChunk::parse(bad), None, "{bad:?}");
        }
        // An explicit value, 0 included, is taken as it is.
        let jlink = "/dev/serial/by-id/usb-SEGGER_J-Link_000123456789-if00";
        let c = WriteChunk::Bytes(0).resolve(jlink);
        assert_eq!(
            (c.bytes, c.to_string()),
            (0, "whole-frame writes (configured)".into())
        );
        let c = WriteChunk::Bytes(32).resolve("/dev/ttyUSB0");
        assert_eq!(c.to_string(), "write chunk 32 B (configured)");
        // `auto` by the name on Linux; elsewhere whole frames.
        let c = WriteChunk::Auto.resolve(jlink);
        if cfg!(target_os = "linux") {
            assert_eq!(c.to_string(), "write chunk 64 B (SEGGER J-Link VCOM, auto)");
        } else {
            assert_eq!(c.to_string(), "whole-frame writes (auto)");
        }
        let c = WriteChunk::Auto.resolve("/dev/nonexistent-tty-for-a-test");
        assert_eq!(c.to_string(), "whole-frame writes (auto)");
    }
}
