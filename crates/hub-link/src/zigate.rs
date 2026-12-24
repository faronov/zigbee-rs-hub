//! The ZiGate host's transport (`hub-zigate`) on a [`TcpPort`]: ZiGate
//! frames over the bridge, as over a UART, without a reset line (the
//! backend resets the radio with `0x0011`).

use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hub_zigate::coord::LinkReport;

use crate::tcp::{TcpLink, TcpPort};

/// What the ZiGate host counts of a stream that is not only its own (the
/// warning of [`TcpLink::set_error_source`](crate::TcpLink::set_error_source)):
/// frames with a bad checksum, length or escape, and answers to commands it
/// did not send (another host on the bridge).
pub fn protocol_errors(c: &hub_zigate::HostCounters) -> u64 {
    [c.rx_bad_checksum, c.rx_bad_length, c.rx_malformed, c.stray]
        .iter()
        .map(|v| u64::from(*v))
        .sum()
}

/// Answers and events the ZiGate host took from the radio (the link's
/// [`TcpLink::set_frame_source`]).
pub fn valid_frames(c: &hub_zigate::HostCounters) -> u64 {
    u64::from(c.answers) + u64::from(c.events)
}

/// Connects the link's status to the ZiGate worker's `report` (its
/// `ZigateOptions::link`): the protocol-error warning ([`protocol_errors`])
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

impl hub_zigate::Transport for TcpPort {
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
