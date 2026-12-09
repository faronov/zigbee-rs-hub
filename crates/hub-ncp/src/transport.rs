//! Byte transport to the NCP and NCP control lines.
//!
//! The core never touches a serial API directly. A platform supplies:
//!
//! - a receive half ([`PortRx`]), read by the link driver's thread when
//!   the port rings it as bytes arrive ([`PortRx::set_bell`]), else by a
//!   reader thread of its own;
//! - a transmit half ([`PortTx`]), owned by the link driver, which also
//!   switches the line rate and RTS/CTS;
//! - optionally [`NcpControl`] for the NCP's EN/BOOT lines (the S3 owns
//!   H2 EN/BOOT on the Thread BR board; on a desktop the bridge maps
//!   DTR/RTS to them).
//!
//! Implementations: `hubctl` (macOS/Linux serial port through the phase-0
//! bridge), `firmware/hub` (S3 UART1 with RTS/CTS), `firmware/gateway`
//! (the Dongle-M's UART to the MG24), [`pipe`] (in-memory, tests and the
//! simulated NCP).

use std::io;
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// What a receive half calls when bytes arrive ([`PortRx::set_bell`]): it
/// wakes the link driver, which then reads them. Called from any thread
/// (an interrupt's event task), it never blocks for long.
pub type Bell = Arc<dyn Fn() + Send + Sync>;

/// The bell of a port that successive drivers share (a gateway's UART,
/// rung from its event task): each driver clears only the bell it
/// installed, so a driver outliving its stop cannot silence the next one's.
pub struct BellSlot(Mutex<Option<Bell>>);

impl BellSlot {
    /// No bell.
    pub const fn new() -> Self {
        Self(Mutex::new(None))
    }

    /// Ring `bell` from now on, replacing any other.
    pub fn install(&self, bell: Bell) {
        *self.0.lock().unwrap() = Some(bell);
    }

    /// Stop ringing `bell` if it is still the installed one; `false` when
    /// another driver's bell replaced it (left in place).
    pub fn clear(&self, bell: &Bell) -> bool {
        let mut slot = self.0.lock().unwrap();
        if slot.as_ref().is_some_and(|b| Arc::ptr_eq(b, bell)) {
            *slot = None;
            true
        } else {
            false
        }
    }

    /// Ring the installed bell, under the lock: the ringer never drops it
    /// (nor the driver queue it holds).
    pub fn ring(&self) {
        if let Some(ring) = self.0.lock().unwrap().as_ref() {
            ring();
        }
    }
}

impl Default for BellSlot {
    fn default() -> Self {
        Self::new()
    }
}

/// UART line settings the host applies on its side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Line {
    /// Bit rate.
    pub baud: u32,
    /// RTS/CTS hardware flow control.
    pub flow: bool,
}

impl Line {
    /// Thread BR board default (spec 4.1, decision N10).
    pub const BR_DEFAULT: Line = Line { baud: 921_600, flow: true };
    /// Fallback for NCP images without flow control (spec 11.5).
    pub const BR_FALLBACK: Line = Line { baud: 460_800, flow: false };
}

/// Receive half of the byte stream.
pub trait PortRx: Send {
    /// Wait up to `timeout` for the first byte, then return what is
    /// buffered. `Ok(0)` on timeout.
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize>;

    /// Discard bytes buffered by the OS or driver (spec 5.5 step 1).
    fn clear_input(&mut self) -> io::Result<()> {
        Ok(())
    }

    /// Ring `bell` whenever bytes arrive from now on (`None`: no more);
    /// `true` when the port can. The link driver then reads the port on its
    /// own thread, with a zero timeout after each ring, instead of keeping
    /// a reader thread blocked in [`read`](Self::read). A port that cannot
    /// (the default) gets the reader thread.
    fn set_bell(&mut self, bell: Option<Bell>) -> bool {
        let _ = bell;
        false
    }
}

/// Transmit half of the byte stream.
pub trait PortTx: Send {
    /// Write every byte (blocking; RTS/CTS may pause it).
    fn write_all(&mut self, data: &[u8]) -> io::Result<()>;

    /// Switch the host side of the line. A transport that cannot change a
    /// setting (a USB bridge that owns flow control) ignores it.
    fn set_line(&mut self, line: Line) -> io::Result<()>;

    /// The rate (baud, 8N1) bytes leave the host at on `line`, which the
    /// link paces its transmissions and its retransmission timeout by
    /// (ZRHP spec 5.6, ACK-first): `line.baud` for a UART, also one behind a
    /// USB-UART bridge. 0, the default, for a transport without one (the
    /// NCP's own USB-Serial-JTAG).
    fn line_rate(&self, line: Line) -> u32 {
        let _ = line;
        0
    }
}

/// A type-erased receive half ([`PortRx`] for boxes).
pub type DynRx = Box<dyn PortRx>;
/// A type-erased transmit half.
pub type DynTx = Box<dyn PortTx>;

/// A boxed receive half, e.g. `Box<dyn PortRx>`: a firmware with more than
/// one kind of port (its UART, a remote radio's TCP link) starts the
/// driver on boxed ports, so its code exists once.
impl<P: PortRx + ?Sized> PortRx for Box<P> {
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        (**self).read(buf, timeout)
    }
    fn clear_input(&mut self) -> io::Result<()> {
        (**self).clear_input()
    }
    fn set_bell(&mut self, bell: Option<Bell>) -> bool {
        (**self).set_bell(bell)
    }
}

/// A boxed transmit half (see the receive half's).
impl<P: PortTx + ?Sized> PortTx for Box<P> {
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        (**self).write_all(data)
    }
    fn set_line(&mut self, line: Line) -> io::Result<()> {
        (**self).set_line(line)
    }
    fn line_rate(&self, line: Line) -> u32 {
        (**self).line_rate(line)
    }
}

/// NCP reset and boot-strap lines.
pub trait NcpControl: Send {
    /// Normal reset: BOOT released, EN pulsed low (≥ 10 ms).
    fn reset(&mut self) -> io::Result<()>;

    /// Reset into the ESP ROM serial loader (spec 11.5, recovery path steps
    /// 1–3). Manual/development path only: the hub never does this on its
    /// own, and after it the byte stream belongs to the operator's flasher.
    fn enter_rom_loader(&mut self) -> io::Result<()>;

    /// Why the lines or the NCP's port are not the host core's now (an
    /// NCP updater has them): the NCP health watchdog judges nothing
    /// meanwhile. `None`: they are.
    fn busy(&self) -> Option<&'static str> {
        None
    }
}

/// An NCP updater's hold for an [`NcpControl::busy`] (the S3's H2
/// updater): set from the update's start until the host runs on the new
/// firmware (the backup, the borrowed port, the bootloader, the new
/// firmware's first session), and while a network kept before the update
/// is restored onto it. The watchdog judges nothing meanwhile.
#[derive(Debug, Default)]
pub struct UpdaterHold {
    update: AtomicBool,
    restore: AtomicBool,
}

impl UpdaterHold {
    /// Nothing held.
    pub const fn new() -> Self {
        Self { update: AtomicBool::new(false), restore: AtomicBool::new(false) }
    }

    /// An update runs (`true`) or ended.
    pub fn set_update(&self, on: bool) {
        self.update.store(on, Ordering::SeqCst);
    }

    /// A kept network is being restored onto the NCP (`true`) or not.
    pub fn set_restore(&self, on: bool) {
        self.restore.store(on, Ordering::SeqCst);
    }

    /// What [`NcpControl::busy`] answers: `ncp update`, `restore` or
    /// `None`.
    pub fn busy(&self) -> Option<&'static str> {
        if self.update.load(Ordering::SeqCst) {
            Some("ncp update")
        } else if self.restore.load(Ordering::SeqCst) {
            Some("restore")
        } else {
            None
        }
    }
}

/// In-memory full-duplex pipe (tests and the simulated NCP).
pub mod pipe {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::Instant;

    #[derive(Default)]
    struct Inner {
        data: VecDeque<u8>,
        closed: bool,
    }

    #[derive(Default)]
    struct Chan {
        inner: Mutex<Inner>,
        cv: Condvar,
        bell: Mutex<Option<Bell>>,
    }

    impl Chan {
        fn push(&self, data: &[u8]) -> io::Result<()> {
            {
                let mut g = self.inner.lock().unwrap();
                if g.closed {
                    return Err(io::ErrorKind::BrokenPipe.into());
                }
                g.data.extend(data);
                self.cv.notify_all();
            }
            let bell = self.bell.lock().unwrap().clone();
            if let Some(b) = bell {
                b();
            }
            Ok(())
        }

        fn pop(&self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
            let deadline = Instant::now() + timeout;
            let mut g = self.inner.lock().unwrap();
            loop {
                if !g.data.is_empty() {
                    let n = buf.len().min(g.data.len());
                    for (slot, byte) in buf.iter_mut().zip(g.data.drain(..n)) {
                        *slot = byte;
                    }
                    return Ok(n);
                }
                if g.closed {
                    return Err(io::ErrorKind::BrokenPipe.into());
                }
                let now = Instant::now();
                if now >= deadline {
                    return Ok(0);
                }
                g = self.cv.wait_timeout(g, deadline - now).unwrap().0;
            }
        }

        fn close(&self) {
            self.inner.lock().unwrap().closed = true;
            self.cv.notify_all();
        }
    }

    /// One end of a pipe.
    pub struct End {
        rx: Arc<Chan>,
        tx: Arc<Chan>,
    }

    /// Receive half of an [`End`]. It rings a bell ([`PortRx::set_bell`]);
    /// [`Rx::without_bell`] is one that does not (a port with a reader
    /// thread).
    pub struct Rx(Arc<Chan>, bool);
    /// Transmit half of an [`End`].
    pub struct Tx(Arc<Chan>);

    /// A connected pair of ends.
    pub fn pair() -> (End, End) {
        let a = Arc::new(Chan::default());
        let b = Arc::new(Chan::default());
        (End { rx: a.clone(), tx: b.clone() }, End { rx: b, tx: a })
    }

    impl End {
        /// Split into halves.
        pub fn split(self) -> (Rx, Tx) {
            (Rx(self.rx, true), Tx(self.tx))
        }
    }

    impl Rx {
        /// Close both directions (the peer sees `BrokenPipe`).
        pub fn close(&self) {
            self.0.close();
        }

        /// The same half without a bell: the driver reads it on a reader
        /// thread.
        pub fn without_bell(self) -> Rx {
            Rx(self.0, false)
        }
    }

    impl PortRx for Rx {
        fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
            self.0.pop(buf, timeout)
        }

        fn set_bell(&mut self, bell: Option<Bell>) -> bool {
            if self.1 {
                *self.0.bell.lock().unwrap() = bell;
            }
            self.1
        }
    }

    impl Tx {
        /// Write bytes.
        pub fn send(&self, data: &[u8]) -> io::Result<()> {
            self.0.push(data)
        }
    }

    impl PortTx for Tx {
        fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
            self.0.push(data)
        }
        fn set_line(&mut self, _line: Line) -> io::Result<()> {
            Ok(())
        }
    }
}

#[cfg(test)]
mod bell_tests {
    use super::*;
    use std::sync::atomic::AtomicU32;

    fn counter() -> (Bell, Arc<AtomicU32>) {
        let n = Arc::new(AtomicU32::new(0));
        let c = n.clone();
        (Arc::new(move || {
            c.fetch_add(1, Ordering::Relaxed);
        }), n)
    }

    #[test]
    fn a_stale_driver_does_not_clear_the_next_drivers_bell() {
        let slot = BellSlot::new();
        let (old, old_rings) = counter();
        let (new, new_rings) = counter();
        slot.install(old.clone());
        slot.ring();
        // A probe driver's stop runs late, after the backend installed its bell.
        slot.install(new.clone());
        assert!(!slot.clear(&old), "not the old driver's bell any more");
        slot.ring();
        assert_eq!((old_rings.load(Ordering::Relaxed), new_rings.load(Ordering::Relaxed)), (1, 1));
        assert!(slot.clear(&new));
        slot.ring();
        assert_eq!(new_rings.load(Ordering::Relaxed), 1);
        assert!(!slot.clear(&new));
    }
}
