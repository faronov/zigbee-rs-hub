//! The in-process NCP's host link and executor: the NCP's
//! [`HostTransport`] over one end of `hub_ncp::transport::pipe` (the hub's
//! ZRHP host holds the other), a `block_on` that parks the NCP thread while
//! its future is pending, and the idle wait.
//!
//! Wake-ups of the parked thread: bytes from the host (the pipe's bell,
//! which also ends the stack's idle receive window: `host_wake`),
//! `esp_idf_radio::time_driver`'s `esp_timer` callback (the PHY's 100/200 µs
//! polls and the idle timer, in the `esp_timer` task), a reset request.

use core::future::Future;
use core::pin::{Pin, pin};
use core::task::{Context, Poll, Waker};
use std::sync::Arc;
use std::task::Wake;
use std::thread::{self, Thread};
use std::time::Duration;

use embassy_time::Timer;
use hub_ncp::transport::PortRx;
use hub_ncp::transport::pipe::{End, Rx, Tx};
use ncp_coordinator_app::HostTransport;
use ncp_coordinator_app::transport::TransportInfo;

/// The NCP's end of the pipe.
pub struct PipeLink {
    rx: Rx,
    tx: Tx,
}

impl PipeLink {
    /// The NCP end `end`; bytes from the host end the stack's idle receive
    /// window (`host_wake::signal`: the receive future returns at once and
    /// the loop services the host) and unpark `ncp` (the NCP thread; also
    /// its idle wait while the stack is stopped).
    pub fn new(end: End, ncp: Thread) -> Self {
        let (mut rx, tx) = end.split();
        rx.set_bell(Some(Arc::new(move || {
            ncp_coordinator_app::host_wake::signal();
            ncp.unpark();
        })));
        Self { rx, tx }
    }

    /// Drops what the host sent before this session (a reset NCP has lost
    /// it, as one behind a UART does).
    pub fn discard_input(&mut self) -> usize {
        let mut buf = [0u8; 256];
        let mut n = 0;
        loop {
            match self.rx.read(&mut buf, Duration::ZERO) {
                Ok(0) | Err(_) => return n,
                Ok(k) => n += k,
            }
        }
    }
}

impl HostTransport for PipeLink {
    fn read(&mut self, buf: &mut [u8]) -> usize {
        // `ZERO`: what is there, never a wait. A closed pipe (never: both
        // ends live for the boot) reads as silence.
        self.rx.read(buf, Duration::ZERO).unwrap_or(0)
    }

    fn write(&mut self, data: &[u8]) -> usize {
        // The pipe takes every byte (unbounded; the host's driver drains
        // it at once).
        match self.tx.send(data) {
            Ok(()) => data.len(),
            Err(_) => 0,
        }
    }

    /// No line: ZRHP has no in-memory transport kind, so the pipe reports
    /// as USB-Serial-JTAG does (kind 1, rate 0: no UART model, no pacing).
    fn info(&self) -> TransportInfo {
        TransportInfo { kind: 1, baud: 0, flow_control: false }
    }
}

struct Unpark(Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.0.unpark();
    }
}

/// Runs `future` on this thread, parked while it is pending (a wake before
/// the park makes the park return at once).
pub fn block_on<F: Future>(future: F) -> F::Output {
    let waker = Waker::from(Arc::new(Unpark(thread::current())));
    let mut context = Context::from_waker(&waker);
    let mut future = pin!(future);
    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut context) {
            return output;
        }
        thread::park();
    }
}

/// The NCP's idle wait: until the timer or any unpark (host bytes, a
/// reset request), whichever comes first.
pub struct Nap {
    timer: Timer,
    polled: bool,
}

impl Nap {
    pub fn new(us: u64) -> Self {
        Self { timer: Timer::after_micros(us), polled: false }
    }
}

impl Future for Nap {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.polled {
            return Poll::Ready(());
        }
        self.polled = true;
        Pin::new(&mut self.timer).poll(cx)
    }
}
