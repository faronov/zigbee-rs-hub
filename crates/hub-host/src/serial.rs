//! The NCP on a local serial port: a USB-UART adapter (CP210x, CH9102,
//! FTDI), a board's USB CDC port, or the phase-0 USB bridge of the Thread
//! BR board (`hubctl --serial`).
//!
//! - [`SerialRx`] and [`SerialTx`]: the ZRHP host core's port halves
//!   (`hub_ncp::transport`); [`SerialTx`] applies a host line's rate and
//!   RTS/CTS.
//! - [`EzspPort`]: the EZSP host's transport (`hub_ezsp::Transport`).
//! - [`BridgeLines`]: a hardware reset through DTR and RTS wired as the
//!   two-transistor auto-reset circuit of ESP boards, which the SONOFF
//!   ZBDongle-E and -P copy: RTS (without DTR) holds the radio in reset,
//!   DTR (without RTS) pulls its boot/BSL pin; both asserted or both
//!   released leave it running.

use std::io;
use std::time::Duration;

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

/// Opens `path` at `baud` with `flow` (reads time out after 50 ms; on
/// Linux the port is opened exclusively).
pub fn open(path: &str, baud: u32, flow: Flow) -> io::Result<Box<dyn SerialPort>> {
    serialport::new(path, baud)
        .flow_control(flow.control())
        .timeout(Duration::from_millis(50))
        .open()
        .map_err(|e| io::Error::other(format!("{path}: {e}")))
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

/// The ZRHP host core's transmit half.
pub struct SerialTx(pub Box<dyn SerialPort>);

impl PortRx for SerialRx {
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        read_timeout(&mut *self.0, buf, timeout)
    }
    fn clear_input(&mut self) -> io::Result<()> {
        self.0.clear(ClearBuffer::Input).map_err(io::Error::other)
    }
}

impl PortTx for SerialTx {
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        io::Write::write_all(&mut self.0, data)
    }
    fn set_line(&mut self, line: Line) -> io::Result<()> {
        if self.0.baud_rate().ok() != Some(line.baud) {
            self.0.set_baud_rate(line.baud).map_err(io::Error::other)?;
        }
        // A line without flow control leaves XON/XOFF alone (the ZRHP
        // lines name RTS/CTS only; a USB bridge owns its own).
        let want = if line.flow {
            FlowControl::Hardware
        } else {
            FlowControl::None
        };
        let have = self.0.flow_control().ok();
        if have != Some(want) && (line.flow || have == Some(FlowControl::Hardware)) {
            self.0.set_flow_control(want).map_err(io::Error::other)?;
        }
        Ok(())
    }
    /// The UART's rate paces the link (spec 5.6).
    fn line_rate(&self, line: Line) -> u32 {
        line.baud
    }
}

/// The EZSP host's transport on a serial port.
pub struct EzspPort(pub Box<dyn SerialPort>);

impl hub_ezsp::Transport for EzspPort {
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        io::Write::write_all(&mut self.0, data)?;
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
