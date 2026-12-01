//! A remote radio over TCP (`hub_link`, as on the ESP hubs): the simulated
//! EmberZNet NCP and the simulated zigbee-rs NCP each behind a
//! serial-over-TCP bridge (a thread pumping the bytes), the daemon
//! connecting to `tcp://127.0.0.1:PORT`.
//!
//! - `backend = auto`: the probes find the right backend, it starts over
//!   the link, and the answer is remembered for the next start.
//! - A bridge whose only client slot is taken (it closes every connection
//!   at once): the link backs off and `hub/info` `radio` warns.
//! - A remote radio with another network: the hub's records stay as they
//!   are, read-only, until the operator decides.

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

struct Daemon {
    child: Child,
    port: u16,
}

impl Daemon {
    fn start(radio_port: u16, data: &Path, extra: &[&str]) -> Daemon {
        let port = free_port();
        let child = Command::new(env!("CARGO_BIN_EXE_zigbee-rs-hub"))
            .arg("--radio")
            .arg(format!("tcp://127.0.0.1:{radio_port}"))
            .args(["--token", "tcp-radio-test-token", "--listen"])
            .arg(format!("127.0.0.1:{port}"))
            .arg("--data-dir")
            .arg(data)
            .args(extra)
            .env_remove("ZRH_CONFIG")
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(data.with_extension("log")).unwrap())
            .spawn()
            .unwrap();
        Daemon { child, port }
    }

    /// An authenticated API session.
    fn client(&self) -> Client {
        let until = Instant::now() + Duration::from_secs(60);
        let ws = loop {
            if let Ok((ws, _)) = tungstenite::connect(format!("ws://127.0.0.1:{}/api", self.port)) {
                break ws;
            }
            assert!(Instant::now() < until, "no API");
            thread::sleep(Duration::from_millis(100));
        };
        let mut c = Client { ws, id: 0 };
        assert_eq!(c.next()["type"], "auth_required");
        c.ws.send(Message::text(
            json!({"type": "auth", "token": "tcp-radio-test-token"}).to_string(),
        ))
        .unwrap();
        assert_eq!(c.next()["type"], "auth_ok");
        c
    }

    fn stop(mut self) {
        // SAFETY: kill(2) on our own child.
        unsafe { libc::kill(self.child.id() as i32, libc::SIGTERM) };
        assert!(self.child.wait().unwrap().success());
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

struct Client {
    ws: tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>,
    id: u64,
}

impl Client {
    fn next(&mut self) -> J {
        loop {
            if let Message::Text(t) = self.ws.read().unwrap() {
                return serde_json::from_str(&t).unwrap();
            }
        }
    }

    /// The whole result frame of `req`.
    fn call(&mut self, req: J) -> J {
        self.id += 1;
        let mut req = req;
        req["id"] = self.id.into();
        self.ws.send(Message::text(req.to_string())).unwrap();
        loop {
            let v = self.next();
            if v["type"] == "result" && v["id"] == self.id {
                return v;
            }
        }
    }

    fn result(&mut self, ty: &str) -> J {
        self.call(json!({"type": ty}))["result"].clone()
    }

    /// Polls `ty` until `done` holds of its result (60 s).
    fn until(&mut self, ty: &str, what: &str, done: impl Fn(&J) -> bool) -> J {
        let until = Instant::now() + Duration::from_secs(60);
        loop {
            let r = self.result(ty);
            if done(&r) {
                return r;
            }
            assert!(Instant::now() < until, "{what}: {r}");
            thread::sleep(Duration::from_millis(200));
        }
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
    let d = Daemon::start(radio, &data, &[]);
    let mut c = d.client();
    c.until("hub/info", "coordinator", |i| i["coordinator_ieee"] == ieee);
    let sys = c.result("hub/system");
    let r = &sys["radio"];
    assert_eq!(r["backend"], backend, "{sys}");
    assert_eq!(r["detection"]["running"], backend, "{sys}");
    assert_eq!(r["detection"]["why"], "detected", "{sys}");
    // The link, as on the ESP hubs: in `hub/system`, `hub/info`, `ncp/status`.
    assert_eq!(r["state"], "connected", "{sys}");
    assert_eq!(r["url"], format!("tcp://127.0.0.1:{radio}"), "{sys}");
    let info = c.result("hub/info");
    assert_eq!(
        (&info["radio"]["state"], &info["radio"]["backend"]),
        (&json!("connected"), &json!(backend)),
        "{info}"
    );
    assert_eq!(c.result("ncp/status")["link"]["state"], "connected");
    drop(c);
    d.stop();
    let hint: J =
        serde_json::from_str(&std::fs::read_to_string(data.join("ncp.json")).unwrap()).unwrap();
    assert_eq!(hint["backend"], backend);

    // The next start asks the remembered backend first.
    let d = Daemon::start(radio, &data, &[]);
    let mut c = d.client();
    c.until("hub/info", "coordinator", |i| i["coordinator_ieee"] == ieee);
    let sys = c.result("hub/system");
    assert_eq!(
        sys["radio"]["detection"]["probes"][0]["probe"], backend,
        "{sys}"
    );
    drop(c);
    d.stop();
    let _ = std::fs::remove_dir_all(&data);
}

/// The simulated EmberZNet NCP of the SONOFF Dongle Max (EmberZNet 7.4.5,
/// EZSP 13) with a network of extended PAN ID `epid`.
fn ezsp_sim(epid: u8) -> Ezsp {
    use hub_ezsp::sim::{Faults, Sim, SimConfig};
    let mut cfg = SimConfig {
        ezsp_version: 13,
        stack_version: hub_ezsp::ezsp::StackVersion(0x7450),
        version_info: [0, 0, 7, 4, 5, 0, 0xAA],
        ..SimConfig::default()
    };
    cfg.network.extended_pan_id = [epid; 8];
    let (sim, transport, _clock) = Sim::new(cfg, Faults::none());
    sim.set_pace(Some(1));
    std::mem::forget(sim);
    Ezsp(transport)
}

#[test]
fn an_emberznet_radio_over_tcp_is_found_and_used() {
    check(ezsp_sim(0xDD), "000b57fffe123456", "ezsp");
}

#[test]
fn a_zigbee_rs_radio_over_tcp_is_found_and_used() {
    let (host, ncp) = hub_ncp::transport::pipe::pair();
    std::mem::forget(hub_ncp::sim::SimNcp::start(ncp));
    let (rx, tx) = host.split();
    check(Zrhp(rx, tx), "020100000000515a", "zrhp");
}

#[test]
fn a_bridge_that_ends_every_connection_is_backed_off_and_warned_of() {
    // Its only client slot taken: every connection closed at once.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let radio = listener.local_addr().unwrap().port();
    let accepted = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
    let a = accepted.clone();
    thread::spawn(move || {
        for s in listener.incoming() {
            a.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            drop(s);
        }
    });
    let data = data_dir("tcp-busy");
    let t0 = Instant::now();
    let d = Daemon::start(radio, &data, &["--backend", "ezsp"]);
    let mut c = d.client();
    let info = c.until("hub/info", "the busy bridge's warning", |i| {
        i["radio"]["warning"]
            .as_str()
            .is_some_and(|w| w.contains("another client"))
    });
    assert_eq!(info["radio"]["state"], "disconnected", "{info}");
    let sys = c.result("hub/system");
    assert!(
        sys["radio"]["short_connections"].as_u64() >= Some(5),
        "{sys}"
    );
    // A growing delay, not a reconnect at once: a handful in that time.
    let n = accepted.load(std::sync::atomic::Ordering::SeqCst);
    let secs = t0.elapsed().as_secs() as u32;
    assert!(n <= 2 + secs / 2, "{n} connections in {secs} s");
    drop(c);
    d.stop();
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn a_remote_radio_with_another_network_leaves_the_records_alone() {
    let data = data_dir("tcp-foreign");
    let rule = json!({"type": "automations/create", "rule": {"id": "r1", "triggers": [], "actions": [{"type": "notify", "message": "x"}]}});

    // The hub's network: its records, a rule.
    let d = Daemon::start(bridge(ezsp_sim(0xDD)), &data, &["--backend", "ezsp"]);
    let mut c = d.client();
    c.until("network/info", "owned", |i| {
        i["registry"]["state"] == "owned"
    });
    assert_eq!(c.call(rule.clone())["success"], true);
    drop(c);
    d.stop();

    // A radio with another network: read-only, nothing changed.
    let d = Daemon::start(bridge(ezsp_sim(0xEE)), &data, &["--backend", "ezsp"]);
    let mut c = d.client();
    let i = c.until("network/info", "foreign", |i| {
        i["registry"]["state"] == "foreign"
    });
    assert_eq!(i["ownership"], "mismatch", "{i}");
    let mut other = rule.clone();
    other["rule"]["id"] = "r2".into();
    let refused = c.call(other);
    assert_eq!(refused["error"]["code"], "registry_read_only", "{refused}");
    let rules = c.result("automations/list");
    assert_eq!(rules["rules"][0]["id"], "r1", "{rules}");
    assert_eq!(rules["rules"].as_array().map(Vec::len), Some(1), "{rules}");
    drop(c);
    d.stop();
    let _ = std::fs::remove_dir_all(&data);
}
