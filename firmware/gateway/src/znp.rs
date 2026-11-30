//! The NCP UART as the ZNP backend's transport (feature `znp`): a TI
//! Z-Stack 3.x.0 coordinator (`docs/znp-backend.md`) on the board's NCP
//! UART, chosen with the setting `ncp backend znp`; the board's NCP reset
//! line is the backend's hardware reset and the NCP health watchdog's
//! ([`BoardLine`]).

use std::io;
use std::time::Duration;

use hub_znp::{LineErrors, Transport};

use crate::{lines, uart};

/// The NCP UART as the hub's ZNP backend's transport: the UART is the
/// backend's while this lives (the whole boot).
pub struct BackendPort {
    _claim: uart::Claim,
}

impl BackendPort {
    /// The backend's port on the UART it claimed.
    pub fn from_claim(claim: uart::Claim) -> Self {
        Self { _claim: claim }
    }
}

/// While the UART is parked: nothing goes out, nothing comes in.
impl Transport for BackendPort {
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        if uart::parked() {
            return Ok(());
        }
        uart::write_all(data)
    }

    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        if uart::parked() {
            std::thread::sleep(timeout.min(Duration::from_millis(100)));
            return Ok(0);
        }
        uart::read(buf, timeout.as_millis().clamp(1, 1000) as u32)
    }

    fn discard_input(&mut self) -> io::Result<()> {
        if uart::parked() {
            return Ok(());
        }
        // Let a frame in progress finish, then drop everything.
        std::thread::sleep(Duration::from_millis(20));
        uart::flush_input();
        Ok(())
    }

    /// The board's reset pulse, loader line released.
    fn reset_radio(&mut self) -> io::Result<bool> {
        if uart::parked() {
            return Ok(false);
        }
        lines::reset_to_app();
        Ok(true)
    }

    fn line_errors(&self) -> LineErrors {
        use std::sync::atomic::Ordering::Relaxed;
        LineErrors { overruns: uart::OVERRUNS.load(Relaxed), errors: uart::LINE_ERRORS.load(Relaxed) }
    }
}

/// The board's NCP reset line for the ZNP backend's NCP health watchdog;
/// held while an NCP updater has the UART ([`crate::ncp::watchdog_hold`]).
#[derive(Debug)]
pub struct BoardLine;

impl hub_coord::watchdog::NcpLine for BoardLine {
    fn reset(&self) -> io::Result<()> {
        if !uart::parked() {
            lines::reset_to_app();
        }
        Ok(())
    }

    fn busy(&self) -> Option<&'static str> {
        crate::ncp::watchdog_hold()
    }
}
