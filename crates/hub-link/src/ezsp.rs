//! The EZSP host's transport (`hub-ezsp`) on a [`TcpPort`]: ASH over the
//! bridge, as over a UART.

use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hub_ezsp::coord::LinkReport;

use crate::tcp::{TcpLink, TcpPort};

/// What the EZSP host counts of a stream that is not only its own (the
/// warning of [`TcpLink::set_error_source`](crate::TcpLink::set_error_source)):
/// ASH frames with bad CRCs, EZSP frames that do not decode, responses to
/// commands it did not send (another host on the bridge), stale RSTACKs.
pub fn protocol_errors(c: &hub_ezsp::LinkCounters) -> u64 {
    [
        c.ash.rx_bad_crc,
        c.host.bad_frames,
        c.host.unexpected_responses,
        c.ash.rx_stale_rstack,
    ]
    .iter()
    .map(|v| u64::from(*v))
    .sum()
}

/// Answers and callbacks the EZSP host took from the NCP (the link's
/// [`TcpLink::set_frame_source`]).
pub fn valid_frames(c: &hub_ezsp::LinkCounters) -> u64 {
    u64::from(c.host.responses) + u64::from(c.host.callbacks)
}

/// Connects the link's status to the EZSP worker's `report` (its
/// `EzspOptions::link`): the protocol-error warning ([`protocol_errors`])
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

impl hub_ezsp::Transport for TcpPort {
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
