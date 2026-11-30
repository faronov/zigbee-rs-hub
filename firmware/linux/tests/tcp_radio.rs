//! A remote radio over TCP with the backend asked (`backend = auto`): the
//! simulated EmberZNet NCP and the simulated zigbee-rs NCP each behind a
//! serial-over-TCP bridge (a thread pumping the bytes), the daemon
//! connecting to `tcp://127.0.0.1:PORT`. The probes find the right backend,
//! it starts over the link, and the answer is remembered for the next
//! start.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value as J, json};
use tungstenite::Message;

/// One end of a byte stream to a simulated NCP.
trait Ncp: Send + 'static {
    fn write(&mut self, data: &[u8]);
    fn read(&mut self, buf: &mut [u8]) -> usize;
}

struct Ezsp(hub_ezsp::sim::SimTransport);

impl Ncp for Ezsp {
    fn write(&mut self, data: &[u8]) {
        hub_ezsp::Transport::write_all(&mut self.0, data).unwrap();
    }
    fn read(&mut self, buf: &mut [u8]) -> usize {
        hub_ezsp::Transport::read(&mut self.0, buf, Duration::from_millis(10)).unwrap_or(0)
    }
}

struct Zrhp(hub_ncp::transport::pipe::Rx, hub_ncp::transport::pipe::Tx);

impl Ncp for Zrhp {
    fn write(&mut self, data: &[u8]) {
        hub_ncp::transport::PortTx::write_all(&mut self.1, data).unwrap();
    }
    fn read(&mut self, buf: &mut [u8]) -> usize {
        hub_ncp::transport::PortRx::read(&mut self.0, buf, Duration::from_millis(10)).unwrap_or(0)
    }
}

/// A serial-over-TCP bridge to `ncp` (one client at a time, as the real
/// ones); its port. One thread owns the NCP: it passes on what the client
/// sent (a reader thread queues it) and sends what the NCP answers.
fn bridge(mut ncp: impl Ncp) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(mut tcp) = conn else { continue };
            let mut from = tcp.try_clone().unwrap();
            let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
            thread::spawn(move || {
                let mut b = [0u8; 256];
                while let Ok(k) = from.read(&mut b) {
                    if k == 0 || tx.send(b[..k].to_vec()).is_err() {
                        break;
                    }
                }
            });
            let mut b = [0u8; 256];
            'conn: loop {
                loop {
                    match rx.try_recv() {
                        Ok(data) => ncp.write(&data),
                        Err(std::sync::mpsc::TryRecvError::Empty) => break,
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => break 'conn,
                    }
                }
                let k = ncp.read(&mut b);
                if k > 0 && tcp.write_all(&b[..k]).is_err() {
                    break;
                }
            }
        }
    });
    port
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

struct Daemon(Child, u16);

impl Daemon {
    fn start(radio_port: u16, data: &Path) -> Daemon {
        let port = free_port();
        let child = Command::new(env!("CARGO_BIN_EXE_zigbee-rs-hub"))
            .arg("--radio")
            .arg(format!("tcp://127.0.0.1:{radio_port}"))
            .args(["--token", "tcp-radio-test-token", "--listen"])
            .arg(format!("127.0.0.1:{port}"))
            .arg("--data-dir")
            .arg(data)
            .env_remove("ZRH_CONFIG")
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(data.with_extension("log")).unwrap())
            .spawn()
            .unwrap();
        Daemon(child, port)
    }

    /// `hub/system` once the hub knows its coordinator `ieee`.
    fn coordinator(&self, ieee: &str) -> J {
        let until = Instant::now() + Duration::from_secs(60);
        let mut ws = loop {
            if let Ok((ws, _)) = tungstenite::connect(format!("ws://127.0.0.1:{}/api", self.1)) {
                break ws;
            }
            assert!(Instant::now() < until, "no API");
            thread::sleep(Duration::from_millis(100));
        };
        let hello = loop {
            if let Message::Text(t) = ws.read().unwrap() {
                break serde_json::from_str::<J>(&t).unwrap();
            }
        };
        assert_eq!(hello["type"], "auth_required");
        ws.send(Message::text(
            json!({"type": "auth", "token": "tcp-radio-test-token"}).to_string(),
        ))
        .unwrap();
        let mut call = |id: u64, ty: &str| -> J {
            ws.send(Message::text(json!({"id": id, "type": ty}).to_string()))
                .unwrap();
            loop {
                if let Message::Text(t) = ws.read().unwrap() {
                    let v: J = serde_json::from_str(&t).unwrap();
                    if v["type"] == "result" && v["id"] == id {
                        return v["result"].clone();
                    }
                }
            }
        };
        for id in 1.. {
            let info = call(id, "hub/info");
            if info["coordinator_ieee"] == ieee {
                return call(0, "hub/system");
            }
            assert!(Instant::now() < until, "{info}");
            thread::sleep(Duration::from_millis(200));
        }
        unreachable!()
    }

    fn stop(mut self) {
        // SAFETY: kill(2) on our own child.
        unsafe { libc::kill(self.0.id() as i32, libc::SIGTERM) };
        assert!(self.0.wait().unwrap().success());
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
    }
}

fn data_dir(name: &str) -> PathBuf {
    let d =
        PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn check(ncp: impl Ncp, ieee: &str, backend: &str) {
    let radio = bridge(ncp);
    let data = data_dir(&format!("tcp-{backend}"));
    let d = Daemon::start(radio, &data);
    let sys = d.coordinator(ieee);
    let r = &sys["radio"];
    assert_eq!(r["backend"], backend, "{sys}");
    assert_eq!(r["detection"]["running"], backend, "{sys}");
    assert_eq!(r["detection"]["why"], "detected", "{sys}");
    assert_eq!(r["tcp"]["connected"], true, "{sys}");
    d.stop();
    let hint: J =
        serde_json::from_str(&std::fs::read_to_string(data.join("ncp.json")).unwrap()).unwrap();
    assert_eq!(hint["backend"], backend);

    // The next start asks the remembered backend first.
    let d = Daemon::start(radio, &data);
    let sys = d.coordinator(ieee);
    assert_eq!(
        sys["radio"]["detection"]["probes"][0]["probe"], backend,
        "{sys}"
    );
    d.stop();
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn an_emberznet_radio_over_tcp_is_found_and_used() {
    use hub_ezsp::sim::{Faults, Sim, SimConfig};
    // EmberZNet 7.4.5, EZSP 13, as on the SONOFF Dongle Max.
    let cfg = SimConfig {
        ezsp_version: 13,
        stack_version: hub_ezsp::ezsp::StackVersion(0x7450),
        version_info: [0, 0, 7, 4, 5, 0, 0xAA],
        ..SimConfig::default()
    };
    let (sim, transport, _clock) = Sim::new(cfg, Faults::none());
    sim.set_pace(Some(1));
    std::mem::forget(sim);
    check(Ezsp(transport), "000b57fffe123456", "ezsp");
}

#[test]
fn a_zigbee_rs_radio_over_tcp_is_found_and_used() {
    let (host, ncp) = hub_ncp::transport::pipe::pair();
    std::mem::forget(hub_ncp::sim::SimNcp::start(ncp));
    let (rx, tx) = host.split();
    check(Zrhp(rx, tx), "020100000000515a", "zrhp");
}
