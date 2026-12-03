//! HTTPS for the hub's own catalog download on a general-purpose OS
//! (`hub_app::catalog::sync`; the Linux daemon, `hubctl serve
//! --catalog-fetch`): ureq with rustls, trusting only the pinned roots of
//! `hub_update::roots` (as the ESP hubs), redirects followed, a resumed
//! download asking for the rest (`Range`), bodies as they are sent
//! (`Accept-Encoding: identity`: a range counts the file's bytes).

use std::io::Read;
use std::sync::Arc;
use std::time::Duration;

use hub_app::catalog::FetchSetup;
use hub_update::fetch::Fetch;

/// The client.
pub struct Https {
    agent: ureq::Agent,
}

impl Https {
    /// A client sending `user_agent` (`zigbee-rs-hub/0.5.0`).
    pub fn new(user_agent: &str) -> Self {
        let roots: Vec<ureq::tls::Certificate<'static>> = hub_update::roots::GITHUB
            .iter()
            .map(|d| ureq::tls::Certificate::from_der(d))
            .collect();
        let tls = ureq::tls::TlsConfig::builder()
            .root_certs(ureq::tls::RootCerts::new_with_certs(&roots))
            .build();
        let agent = ureq::Agent::config_builder()
            .tls_config(tls)
            .user_agent(user_agent)
            .accept_encoding("identity")
            .timeout_connect(Some(Duration::from_secs(20)))
            .timeout_recv_response(Some(Duration::from_secs(30)))
            .timeout_recv_body(Some(Duration::from_secs(300)))
            .build()
            .new_agent();
        Self { agent }
    }

    /// The catalog's download through it.
    pub fn setup(user_agent: &str) -> FetchSetup {
        FetchSetup {
            fetch: Arc::new(Self::new(user_agent)),
            stack: 256 * 1024,
        }
    }
}

impl Fetch for Https {
    fn get(
        &self,
        url: &str,
        accept: &str,
        max: u64,
        sink: &mut dyn FnMut(&[u8]) -> Result<(), String>,
    ) -> Result<u64, String> {
        self.get_from(url, accept, 0, max, sink)
    }

    fn get_from(
        &self,
        url: &str,
        accept: &str,
        from: u64,
        max: u64,
        sink: &mut dyn FnMut(&[u8]) -> Result<(), String>,
    ) -> Result<u64, String> {
        let mut req = self.agent.get(url).header("Accept", accept);
        if from > 0 {
            req = req.header("Range", format!("bytes={from}-"));
        }
        let resp = req.call().map_err(|e| format!("{url}: {e}"))?;
        // The whole file (no range asked, or the server ignored it): its
        // first `from` bytes are dropped.
        let mut skip = match resp.status().as_u16() {
            200 => from,
            206 if from > 0 => 0,
            s => return Err(format!("{url}: HTTP {s}")),
        };
        let mut body = resp.into_body().into_reader();
        let mut buf = vec![0u8; 16 * 1024];
        let mut total = 0u64;
        loop {
            let n = body
                .read(&mut buf)
                .map_err(|e| format!("{url}: {e} after {total} B"))?;
            if n == 0 {
                return Ok(total);
            }
            let drop = skip.min(n as u64) as usize;
            skip -= drop as u64;
            if drop == n {
                continue;
            }
            total += (n - drop) as u64;
            if total > max {
                return Err(format!("{url}: more than {max} B"));
            }
            sink(&buf[drop..n])?;
        }
    }
}
