//! The ZNP host's transport (`hub-znp`) on a [`TcpPort`]: MT frames over
//! the bridge, as over a UART, without a reset line (the backend resets
//! the radio with `SYS_RESET_REQ`).

use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hub_znp::coord::LinkReport;

use crate::tcp::{TcpLink, TcpPort};

/// What the ZNP host counts of a stream that is not only its own (the
/// warning of [`TcpLink::set_error_source`](crate::TcpLink::set_error_source)):
/// MT frames with a bad FCS or header, indications that do not decode, and
/// responses to requests it did not send (another host on the bridge).
pub fn protocol_errors(c: &hub_znp::HostCounters) -> u64 {
    [
        c.rx_bad_fcs,
        c.rx_bad_header,
        c.bad_callbacks,
        c.stray_srsps,
    ]
    .iter()
    .map(|v| u64::from(*v))
    .sum()
}

/// Answers and indications the ZNP host took from the NCP (the link's
/// [`TcpLink::set_frame_source`]).
pub fn valid_frames(c: &hub_znp::HostCounters) -> u64 {
    u64::from(c.sreq_answers) + u64::from(c.callbacks)
}

/// Connects the link's status to the ZNP worker's `report` (its
/// `ZnpOptions::link`): the protocol-error warning ([`protocol_errors`])
/// and the stable connections that reset the retry delay
/// ([`valid_frames`]).
pub fn attach(link: &TcpLink, report: &Arc<Mutex<LinkReport>>) {
    let r = report.clone();
    link.set_error_source(move || {
        protocol_errors(&r.lock().unwrap_or_else(|p| p.into_inner()).counters)
    });
    let r = report.clone();
    link.set_frame_source(move || {
        valid_frames(&r.lock().unwrap_or_else(|p| p.into_inner()).counters)
    });
}

impl hub_znp::Transport for TcpPort {
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        self.send(data)
    }

    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        self.recv(buf, timeout)
    }

    fn discard_input(&mut self) -> io::Result<()> {
        self.drain();
        Ok(())
    }
}
