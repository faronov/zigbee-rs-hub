//! A loopback serial-over-TCP bridge (feature `bridge`, for tests and
//! desktop tools): a TCP server on 127.0.0.1 that pumps the bytes between
//! its clients and a simulated NCP, as ESPHome's `stream_server` pumps
//! them between its client and the radio's UART; with outages (the
//! connection closed, the port refused for a while) and garbage on the
//! stream (another client's traffic).

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(feature = "zrhp")]
use hub_ncp::transport::{PortRx, pipe};

use crate::radio::TcpAddr;

/// The simulated radio behind the bridge.
pub trait SimRadio: Send + 'static {
    /// Bytes from the client to the radio.
    fn put(&mut self, data: &[u8]);
    /// What the radio sent, waiting a little.
    fn take(&mut self, buf: &mut [u8]) -> usize;
}

/// `hub-ncp`'s simulated ZRHP NCP: the host end of its pipe.
#[cfg(feature = "zrhp")]
pub struct ZrhpSim(pub pipe::Rx, pub pipe::Tx);

#[cfg(feature = "zrhp")]
impl SimRadio for ZrhpSim {
    fn put(&mut self, data: &[u8]) {
        let _ = self.1.send(data);
    }
    fn take(&mut self, buf: &mut [u8]) -> usize {
        self.0.read(buf, Duration::from_millis(2)).unwrap_or(0)
    }
}

/// `hub-ezsp`'s simulated EmberZNet NCP: its host-side transport.
#[cfg(feature = "ezsp")]
pub struct EzspSim<T>(pub T);

#[cfg(feature = "ezsp")]
impl<T: hub_ezsp::Transport + Send + 'static> SimRadio for EzspSim<T> {
    fn put(&mut self, data: &[u8]) {
        let _ = hub_ezsp::Transport::write_all(&mut self.0, data);
    }
    fn take(&mut self, buf: &mut [u8]) -> usize {
        hub_ezsp::Transport::read(&mut self.0, buf, Duration::from_millis(2)).unwrap_or(0)
    }
}

/// `hub-znp`'s simulated Z-Stack coordinator: its host-side transport.
#[cfg(feature = "znp")]
pub struct ZnpSim<T>(pub T);

#[cfg(feature = "znp")]
impl<T: hub_znp::Transport + Send + 'static> SimRadio for ZnpSim<T> {
    fn put(&mut self, data: &[u8]) {
        let _ = hub_znp::Transport::write_all(&mut self.0, data);
    }
    fn take(&mut self, buf: &mut [u8]) -> usize {
        hub_znp::Transport::read(&mut self.0, buf, Duration::from_millis(2)).unwrap_or(0)
    }
}

/// `hub-zigate`'s simulated Hub NCP image: its host-side transport.
#[cfg(feature = "zigate")]
pub struct ZigateSim<T>(pub T);

#[cfg(feature = "zigate")]
impl<T: hub_zigate::Transport + Send + 'static> SimRadio for ZigateSim<T> {
    fn put(&mut self, data: &[u8]) {
        let _ = hub_zigate::Transport::write_all(&mut self.0, data);
    }
    fn take(&mut self, buf: &mut [u8]) -> usize {
        hub_zigate::Transport::read(&mut self.0, buf, Duration::from_millis(2)).unwrap_or(0)
    }
}

#[derive(Default)]
struct Control {
    /// Close the client's connection; refuse new ones until then.
    outage: Option<Instant>,
    garbage: Vec<u8>,
    clients: u32,
}

/// The loopback bridge on a fixed port: every client gets the radio's
/// bytes, every client's bytes go to the radio.
pub struct Bridge {
    port: u16,
    ctl: Arc<Mutex<Control>>,
}

impl Bridge {
    /// Serves `radio` on a free loopback port.
    pub fn start(radio: impl SimRadio) -> Bridge {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let ctl = Arc::new(Mutex::new(Control::default()));
        let c = ctl.clone();
        thread::spawn(move || serve(listener, port, radio, c));
        Bridge { port, ctl }
    }

    /// Its address.
    pub fn addr(&self) -> TcpAddr {
        TcpAddr {
            host: "127.0.0.1".into(),
            port: self.port,
        }
    }

    /// The connection closes now; connections are refused for `d`.
    pub fn outage(&self, d: Duration) {
        self.ctl.lock().unwrap().outage = Some(Instant::now() + d);
    }

    /// Bytes the client receives next, not from the radio (another
    /// client's traffic, a mismatched UART rate).
    pub fn garbage(&self, bytes: &[u8]) {
        self.ctl.lock().unwrap().garbage.extend_from_slice(bytes);
    }

    /// Connections accepted.
    pub fn clients(&self) -> u32 {
        self.ctl.lock().unwrap().clients
    }
}

fn serve(mut listener: TcpListener, port: u16, mut radio: impl SimRadio, ctl: Arc<Mutex<Control>>) {
    let mut buf = [0u8; 512];
    let mut clients: Vec<TcpStream> = Vec::new();
    listener.set_nonblocking(true).unwrap();
    loop {
        let (outage, garbage) = {
            let mut c = ctl.lock().unwrap();
            (c.outage, std::mem::take(&mut c.garbage))
        };
        if let Some(t) = outage {
            // Every connection closed, the port refused for the outage; the
            // radio keeps running (and talking) meanwhile.
            for c in clients.drain(..) {
                let _ = c.shutdown(std::net::Shutdown::Both);
            }
            drop(listener);
            while Instant::now() < t {
                let _ = radio.take(&mut buf);
            }
            ctl.lock().unwrap().outage = None;
            listener = TcpListener::bind(("127.0.0.1", port)).unwrap();
            listener.set_nonblocking(true).unwrap();
        }
        while let Ok((s, _)) = listener.accept() {
            s.set_nonblocking(false).unwrap();
            s.set_read_timeout(Some(Duration::from_millis(1))).unwrap();
            ctl.lock().unwrap().clients += 1;
            clients.push(s);
        }
        if !garbage.is_empty() {
            clients.retain(|mut c| c.write_all(&garbage).is_ok());
        }
        // Every client's bytes go to the radio, the radio's to every client
        // (as ESPHome's stream_server: a second client corrupts both).
        clients.retain(|mut c| match c.read(&mut buf) {
            Ok(0) => false,
            Ok(n) => {
                radio.put(&buf[..n]);
                true
            }
            Err(e) => matches!(
                e.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            ),
        });
        let n = radio.take(&mut buf);
        if n > 0 {
            clients.retain(|mut c| c.write_all(&buf[..n]).is_ok());
        }
    }
}
