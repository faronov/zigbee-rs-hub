//! The NCP UART as the ZRHP host core's port (`hub_ncp::transport`), for
//! the zigbee-rs NCP on the MG24 (460 800 Bd product rate, 115 200 as the
//! host's fallback, no flow control: zigbee-rs `docs/book/src/advanced/
//! host-protocol.md` 4.4 and 7.9) or on the CC2652P7 (115 200 only), and
//! the NCP's reset line as its `NcpControl`.
//!
//! The backend's ports ([`Gate::Backend`]) are parked while the NCP
//! updater has the UART (`uart::lease`): nothing goes out, nothing comes
//! in, line changes wait for the UART to be given back, and a reset the
//! host core asks for is not made. The probes' ports ([`Gate::Probe`])
//! are used by whoever has the UART.

use std::io;
use std::time::Duration;

use hub_core::profile::{BoardProfile, NcpChip};
use hub_ncp::transport::{Line, NcpControl, PortRx, PortTx};

use crate::{lines, uart};

/// The MG24 ZRHP NCP's product rate, then the host's fallback.
pub const LINES: [Line; 2] = [Line { baud: 460_800, flow: false }, Line { baud: 115_200, flow: false }];

/// The line settings the host core tries: the MG24's ([`LINES`]), else
/// the board's (the CC2652P7 NCP runs at 115 200 only).
pub fn lines(board: &BoardProfile) -> Vec<Line> {
    match board.ncp {
        NcpChip::Efr32Mg24 => LINES.to_vec(),
        _ => board.uart.lines().map(|l| Line { baud: l.baud, flow: l.flow }).collect(),
    }
}

/// Whose port.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate {
    /// The backend's: parked while the NCP updater has the UART.
    Backend,
    /// A probe's (its caller has the UART).
    Probe,
}

impl Gate {
    fn parked(self) -> bool {
        self == Gate::Backend && uart::parked()
    }
}

/// Receive half; holds the bell it installed until its driver clears it.
pub struct Rx(pub Gate, Option<hub_ncp::transport::Bell>);

impl Rx {
    /// The receive half through `gate`.
    pub fn new(gate: Gate) -> Self {
        Self(gate, None)
    }
}

impl PortRx for Rx {
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        if self.0.parked() {
            std::thread::sleep(timeout.min(Duration::from_millis(100)));
            return Ok(0);
        }
        uart::read(buf, timeout.as_millis().min(1000) as u32)
    }

    fn clear_input(&mut self) -> io::Result<()> {
        if !self.0.parked() {
            uart::flush_input();
        }
        Ok(())
    }

    /// The UART driver's event task rings it: the link driver reads the
    /// port itself (no `zrhp-rx` thread).
    fn set_bell(&mut self, bell: Option<hub_ncp::transport::Bell>) -> bool {
        match bell {
            Some(b) => {
                uart::BELL.install(b.clone());
                self.1 = Some(b);
            }
            // Only this driver's bell: a probe's driver stopping after the
            // backend's started must not silence it.
            None => {
                if let Some(own) = self.1.take() {
                    uart::BELL.clear(&own);
                }
            }
        }
        true
    }
}

/// Transmit half.
pub struct Tx(pub Gate);

impl PortTx for Tx {
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        if self.0.parked() {
            return Ok(());
        }
        uart::write_all(data)
    }

    /// No RTS/CTS on the Dongle-M: only the rate changes.
    fn set_line(&mut self, line: Line) -> io::Result<()> {
        match self.0 {
            Gate::Backend => uart::set_backend_baud(line.baud),
            Gate::Probe => uart::set_baud(line.baud),
        }
        Ok(())
    }
    /// A UART (no RTS/CTS on the Dongle-M): the link paces itself by its rate.
    fn line_rate(&self, line: Line) -> u32 {
        line.baud
    }
}

/// The NCP's reset line. A bootloader is the NCP updater's (`ncp`: the
/// MG24's Gecko bootloader; `bsl`: a TI radio's ROM bootloader), not the
/// host core's.
pub struct NcpLines;

impl NcpControl for NcpLines {
    fn reset(&mut self) -> io::Result<()> {
        if !uart::parked() {
            lines::reset_to_app();
        }
        Ok(())
    }

    fn enter_rom_loader(&mut self) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "the NCP's bootloader is entered by the NCP updater (ncp/update/start, or `ncp bsl` on the console)"))
    }

    fn busy(&self) -> Option<&'static str> {
        crate::hub::ncp_hold()
    }
}
