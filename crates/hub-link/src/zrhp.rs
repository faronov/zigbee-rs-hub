//! The ZRHP host core's port traits (`hub-ncp`) on a [`TcpPort`], and the
//! host driver's settings for a remote radio.

use std::io;
use std::time::Duration;

use hub_ncp::DriverConfig;
use hub_ncp::transport::{Line, PortRx, PortTx};

use crate::tcp::{TcpLink, TcpPort};

impl PortRx for TcpPort {
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        self.recv(buf, timeout)
    }

    fn clear_input(&mut self) -> io::Result<()> {
        self.drain();
        Ok(())
    }
}

impl PortTx for TcpPort {
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        self.send(data)
    }

    /// The bridge owns the remote UART: nothing to switch here.
    fn set_line(&mut self, _line: Line) -> io::Result<()> {
        Ok(())
    }

    /// The remote UART's rate when it was configured ([`driver`]), else 0:
    /// no line rate, as for USB.
    fn line_rate(&self, line: Line) -> u32 {
        line.baud
    }
}

/// What the ZRHP link counts of a stream that is not only its own (the
/// warning of [`TcpLink::set_error_source`](crate::TcpLink::set_error_source)):
/// frames that do not decode, frames of another session or with no session
/// (another host on the bridge resets the NCP's link again and again),
/// resets that are not its own.
pub fn protocol_errors(c: &hub_ncp::zrhp::link::LinkCounters) -> u64 {
    [
        c.rx_bad_frame,
        c.rx_epoch_mismatch,
        c.rx_not_in_session,
        c.rx_stale_reset,
    ]
    .iter()
    .map(|v| u64::from(*v))
    .sum()
}

/// Frames the ZRHP link took as its own: decoded frames less those of
/// another session or none (the link's [`TcpLink::set_frame_source`]).
pub fn valid_frames(c: &hub_ncp::zrhp::link::LinkCounters) -> u64 {
    let other = u64::from(c.rx_epoch_mismatch)
        + u64::from(c.rx_not_in_session)
        + u64::from(c.rx_stale_reset);
    u64::from(c.rx_frames).saturating_sub(other)
}

/// Connects the link's status to `hub`'s link counters: the protocol-error
/// warning ([`protocol_errors`]) and the stable connections that reset the
/// retry delay ([`valid_frames`]).
pub fn attach(link: &TcpLink, hub: &hub_ncp::lifecycle::Hub) {
    let h = hub.clone();
    link.set_error_source(move || protocol_errors(&h.client().counters()));
    let h = hub.clone();
    link.set_frame_source(move || valid_frames(&h.client().counters()));
}

/// The host driver over a remote radio: one line, whose rate is the
/// remote UART's when known (`baud`; the link paces its frames and floors
/// its retransmission timeout by it, ZRHP spec 5.6) and 0 otherwise, and a
/// retransmission timeout for a LAN path (Wi-Fi adds tens of
/// milliseconds, sometimes hundreds) rather than a wire.
pub fn driver(cfg: &mut DriverConfig, baud: Option<u32>) {
    cfg.lines = vec![Line {
        baud: baud.unwrap_or(0),
        flow: false,
    }];
    cfg.link.rto_initial_us = cfg.link.rto_initial_us.max(300_000);
    cfg.link.rto_min_us = cfg.link.rto_min_us.max(100_000);
}
