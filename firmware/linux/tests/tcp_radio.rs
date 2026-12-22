//! A remote radio over TCP (`hub_link`, as on the ESP hubs): the simulated
//! EmberZNet NCP, the simulated zigbee-rs NCP and the simulated Z-Stack
//! coordinator each behind a serial-over-TCP bridge (a thread pumping the
//! bytes), the daemon connecting to `tcp://127.0.0.1:PORT`.
//!
//! - `backend = auto`: the probes find the right backend, it starts over
//!   the link, and the answer is remembered for the next start.
//! - `--probe`: what answered, as JSON, and the exit status.
//! - A bridge whose only client slot is taken (it closes every connection
//!   at once): the link backs off and `hub/info` `radio` warns.
//! - A remote radio with another network: the hub's records stay as they
//!   are, read-only, until the operator decides.
//! - A ZiGate with the Hub NCP ABI image (`--backend zigate`, feature
//!   `zigate`): it runs, `--probe --backend zigate` names it, and a stock
//!   ZiGate firmware is refused.
//!
//! `ZRH_SMOKE_BIN` runs another build of the daemon (a static musl binary
//! under QEMU), as in `smoke.rs`.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value as J, json};
use tungstenite::Message;

fn binary() -> PathBuf {
    std::env::var_os("ZRH_SMOKE_BIN").map_or_else(
        || PathBuf::from(env!("CARGO_BIN_EXE_zigbee-rs-hub")),
        PathBuf::from,
    )
}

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

struct Znp(hub_znp::sim::SimTransport);

impl Ncp for Znp {
    fn write(&mut self, data: &[u8]) {
        hub_znp::Transport::write_all(&mut self.0, data).unwrap();
    }
    fn read(&mut self, buf: &mut [u8]) -> usize {
        hub_znp::Transport::read(&mut self.0, buf, Duration::from_millis(10)).unwrap_or(0)
    }
}

#[cfg(feature = "zigate")]
struct Zigate(hub_zigate::sim::SimTransport);

#[cfg(feature = "zigate")]
impl Ncp for Zigate {
    fn write(&mut self, data: &[u8]) {
        hub_zigate::Transport::write_all(&mut self.0, data).unwrap();
    }
    fn read(&mut self, buf: &mut [u8]) -> usize {
        hub_zigate::Transport::read(&mut self.0, buf, Duration::from_millis(10)).unwrap_or(0)
    }
}

/// A radio that never answers.
struct Silent;

impl Ncp for Silent {
    fn write(&mut self, _: &[u8]) {}
    fn read(&mut self, _: &mut [u8]) -> usize {
        thread::sleep(Duration::from_millis(10));
        0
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
        let child = Command::new(binary())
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
    if backend == "znp" {
        assert_eq!(
            info["ncp_fw"], "Z-Stack 3.x.0 20250321 (MT 2.7.1, transport 2)",
            "{info}"
        );
        assert_eq!(
            r["detection"]["identity"]["version"]["revision"], 20250321,
            "{sys}"
        );
        assert_eq!(r["znp"]["sessions"], 1, "{sys}");
    }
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

/// The simulated Z-Stack 3.x.0 coordinator (Koenkk 20250321, as on a
/// SLZB-06 with Z-Stack firmware) with a network of extended PAN ID `epid`.
fn znp_sim(epid: u8) -> Znp {
    let mut cfg = hub_znp::sim::SimConfig::default();
    cfg.network.ext_pan_id = [epid; 8];
    let (sim, transport, _clock) = hub_znp::sim::Sim::new(cfg);
    sim.set_pace(Some(1));
    std::mem::forget(sim);
    Znp(transport)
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
fn a_z_stack_radio_over_tcp_is_found_and_used() {
    check(znp_sim(0xDD), "00124b00a1b2c3d4", "znp");
}

/// `--probe` on each simulated radio, and on one that never answers: the
/// JSON on stdout and the exit status.
#[test]
fn probe_prints_what_answers() {
    let probe = |ncp: Box<dyn FnOnce() -> u16>| {
        let radio = ncp();
        let out = Command::new(binary())
            .arg("--radio")
            .arg(format!("tcp://127.0.0.1:{radio}"))
            .arg("--probe")
            .env_remove("ZRH_CONFIG")
            .stderr(Stdio::null())
            .output()
            .unwrap();
        let v: J = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["radio"], format!("tcp://127.0.0.1:{radio}"), "{v}");
        (out.status.success(), v)
    };
    let (ok, v) = probe(Box::new(|| bridge(znp_sim(0xDD))));
    assert!(ok, "{v}");
    assert_eq!(
        (&v["backend"], &v["ieee"]),
        (&json!("znp"), &json!("00124b00a1b2c3d4")),
        "{v}"
    );
    assert_eq!(
        v["version"],
        json!({"product": 1, "product_name": "Z-Stack 3.x.0", "transport": 2, "major": 2, "minor": 7, "maint": 1, "revision": 20250321}),
        "{v}"
    );
    let asked: Vec<&str> = v["probes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["probe"].as_str().unwrap())
        .collect();
    assert_eq!(asked, ["ezsp", "zrhp", "znp"], "{v}");

    let (ok, v) = probe(Box::new(|| bridge(ezsp_sim(0xDD))));
    assert!(
        ok && v["backend"] == "ezsp" && v["ieee"] == "000b57fffe123456",
        "{v}"
    );
    let (ok, v) = probe(Box::new(|| {
        let (host, ncp) = hub_ncp::transport::pipe::pair();
        std::mem::forget(hub_ncp::sim::SimNcp::start(ncp));
        let (rx, tx) = host.split();
        bridge(Zrhp(rx, tx))
    }));
    assert!(
        ok && v["backend"] == "zrhp" && v["ieee"] == "020100000000515a",
        "{v}"
    );
    let (ok, v) = probe(Box::new(|| bridge(Silent)));
    assert!(!ok && v["backend"].is_null() && v["found"].is_null(), "{v}");
    assert_eq!(v["probes"].as_array().map(Vec::len), Some(4), "{v}");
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
    foreign("ezsp", &|epid| Box::new(ezsp_sim(epid)));
}

#[test]
fn a_remote_z_stack_radio_with_another_network_leaves_the_records_alone() {
    foreign("znp", &|epid| Box::new(znp_sim(epid)));
}

impl Ncp for Box<dyn Ncp> {
    fn write(&mut self, data: &[u8]) {
        (**self).write(data)
    }
    fn read(&mut self, buf: &mut [u8]) -> usize {
        (**self).read(buf)
    }
}

fn foreign(backend: &str, sim: &dyn Fn(u8) -> Box<dyn Ncp>) {
    let data = data_dir(&format!("tcp-foreign-{backend}"));
    let rule = json!({"type": "automations/create", "rule": {"id": "r1", "triggers": [], "actions": [{"type": "notify", "message": "x"}]}});

    // The hub's network: its records, a rule. EmberZNet: a fresh hub
    // leaves the radio's stored network down until the operator adopts it.
    let d = Daemon::start(bridge(sim(0xDD)), &data, &["--backend", backend]);
    let mut c = d.client();
    if backend == "ezsp" {
        // Adopted once the session is ready (before, `invalid_state`).
        c.until("network/info", "held", |i| {
            i["held"]["channel"] == 15 && i["session"] == "ready"
        });
        let a = c.call(json!({"type": "network/adopt", "confirm": "ADOPT"}));
        assert_eq!(a["success"], true, "{a}");
    }
    c.until("network/info", "owned", |i| {
        i["registry"]["state"] == "owned"
    });
    assert_eq!(c.call(rule.clone())["success"], true);
    drop(c);
    d.stop();

    // A radio with another network: read-only, nothing changed (EmberZNet:
    // not even brought up).
    let d = Daemon::start(bridge(sim(0xEE)), &data, &["--backend", backend]);
    let mut c = d.client();
    if backend == "ezsp" {
        let i = c.until("network/info", "held", |i| i["held"].is_object());
        assert_eq!(
            (&i["state"], &i["ownership"], &i["registry"]["state"]),
            (&json!("none"), &json!("unknown"), &json!("unverified")),
            "{i}"
        );
    } else {
        let i = c.until("network/info", "foreign", |i| {
            i["registry"]["state"] == "foreign"
        });
        assert_eq!(i["ownership"], "mismatch", "{i}");
    }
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

/// The simulated ZiGate (Hub NCP ABI image, or a stock firmware) behind a
/// bridge.
#[cfg(feature = "zigate")]
fn zigate_bridge(stock: Option<u32>) -> (hub_zigate::sim::Sim, u16) {
    let (sim, transport, _clock) = hub_zigate::sim::Sim::new(hub_zigate::sim::SimConfig {
        stock,
        ..Default::default()
    });
    (sim, bridge(Zigate(transport)))
}

#[cfg(feature = "zigate")]
#[test]
fn a_zigate_over_tcp_runs_on_backend_zigate() {
    let (sim, radio) = zigate_bridge(None);
    let data = data_dir("tcp-zigate");
    let d = Daemon::start(radio, &data, &["--backend", "zigate"]);
    let mut c = d.client();
    let ieee = "00158d0000516901";
    c.until("hub/info", "coordinator", |i| i["coordinator_ieee"] == ieee);
    let sys = c.result("hub/system");
    let r = &sys["radio"];
    assert_eq!(
        (&r["backend"], &r["setting"]),
        (&json!("zigate"), &json!("zigate")),
        "{sys}"
    );
    assert_eq!(r["zigate"]["sessions"], 1, "{sys}");
    assert_eq!(r["state"], "connected", "{sys}");
    let net = c.result("network/info");
    // API 1 has no `ncp.backend` value for it: absent (`hub/system` says it).
    assert!(net["ncp"].get("backend").is_none(), "{net}");
    assert!(
        net["ncp"]["fw"]
            .as_str()
            .is_some_and(|f| f.starts_with("3.23 hub ABI 1.0")),
        "{net}"
    );
    assert!(
        net["ncp"]["board"]
            .as_str()
            .is_some_and(|b| b.starts_with("JN5169")),
        "{net}"
    );
    // Passthrough on: the radio leaves ZCL and ZDO to the hub.
    assert_eq!(sim.ncp(|n| n.mode()), 3);
    drop(c);
    d.stop();
    let _ = std::fs::remove_dir_all(&data);
}

#[cfg(feature = "zigate")]
#[test]
fn a_reset_with_a_pan_id_the_zigate_cannot_take_erases_nothing() {
    let (sim, radio) = zigate_bridge(None);
    let data = data_dir("tcp-zigate-reset");
    let d = Daemon::start(radio, &data, &["--backend", "zigate"]);
    let mut c = d.client();
    let i = c.until("network/info", "up", |i| i["state"] == "up");
    assert_eq!(i["form_pan_id"], false, "{i}");
    let r = c.call(json!({"type": "network/reset", "confirm": "RESET", "channel": 20, "pan_id": 0x1A2B, "skip_backup": true}));
    assert_eq!(r["error"]["code"], "invalid_value", "{r}");
    // Refused before the reset: the radio keeps its network.
    assert!(sim.ncp(|n| n.network().is_some()));
    assert!(!sim.ncp(|n| {
        n.commands()
            .contains(&hub_zigate::msg::ty::ERASE_PERSISTENT_DATA)
    }));
    drop(c);
    d.stop();
    let _ = std::fs::remove_dir_all(&data);
}

#[cfg(feature = "zigate")]
#[test]
fn a_reset_while_the_session_negotiates_changes_nothing() {
    let (sim, radio) = zigate_bridge(None);
    sim.ncp(|n| n.stall(Some(hub_zigate::msg::ty::HUB_INFO)));
    let data = data_dir("tcp-zigate-reset-negotiating");
    let d = Daemon::start(radio, &data, &["--backend", "zigate"]);
    let mut c = d.client();
    let r = c.call(json!({"type": "network/reset", "confirm": "RESET", "channel": 20}));
    assert_eq!(r["error"]["code"], "invalid_state", "{r}");
    sim.ncp(|n| n.stall(None));
    c.until("network/info", "up", |i| i["state"] == "up");
    std::thread::sleep(Duration::from_millis(500));
    assert!(!sim.ncp(|n| {
        n.commands()
            .contains(&hub_zigate::msg::ty::ERASE_PERSISTENT_DATA)
    }));
    assert!(sim.ncp(|n| n.network().is_some()));
    drop(c);
    d.stop();
    let _ = std::fs::remove_dir_all(&data);
}

#[cfg(feature = "zigate")]
#[test]
fn probe_with_backend_zigate_names_the_image() {
    let probe_with = |radio: u16, extra: &[&str]| {
        let out = Command::new(binary())
            .arg("--radio")
            .arg(format!("tcp://127.0.0.1:{radio}"))
            .args(["--backend", "zigate", "--probe"])
            .args(extra)
            .env_remove("ZRH_CONFIG")
            .stderr(Stdio::null())
            .output()
            .unwrap();
        let v: J = serde_json::from_slice(&out.stdout).unwrap();
        (out.status.success(), v)
    };
    let probe = |radio: u16| probe_with(radio, &[]);
    let (sim, radio) = zigate_bridge(None);
    let (ok, v) = probe(radio);
    assert!(ok, "{v}");
    assert_eq!(
        (&v["backend"], &v["firmware"], &v["hub_abi"], &v["ieee"]),
        (
            &json!("zigate"),
            &json!("3.23"),
            &json!("1.0"),
            &json!("00158d0000516901")
        ),
        "{v}"
    );
    // Only the ZiGate's own reads: no mode, no other protocol's probes.
    assert_eq!(sim.ncp(|n| n.mode()), 0);
    // The variant asked for: the simulated image is LEGACY.
    let (_sim, radio) = zigate_bridge(None);
    assert!(probe_with(radio, &["--probe-rf-module", "LEGACY"]).0);
    let (_sim, radio) = zigate_bridge(None);
    let (ok, v) = probe_with(radio, &["--probe-rf-module", "JN5169_M00_ETSI"]);
    assert!(!ok, "{v}");
    let (_sim, radio) = zigate_bridge(Some(0x0003_031E));
    let (ok, v) = probe(radio);
    assert!(!ok, "a stock firmware probed as usable: {v}");
    assert_eq!(v["firmware"], "3.1e", "{v}");
    assert!(
        v["found"].as_str().is_some_and(|f| f.contains("stock")),
        "{v}"
    );
    // HUB_INFO unanswered after a version answer: not taken for stock.
    let (sim, radio) = zigate_bridge(None);
    sim.ncp(|n| n.stall(Some(hub_zigate::msg::ty::HUB_INFO)));
    let (ok, v) = probe(radio);
    assert!(!ok, "{v}");
    assert!(v.get("found").is_none(), "{v}");
    assert!(
        v["error"]
            .as_str()
            .is_some_and(|e| e.contains("run --probe again")),
        "{v}"
    );
}
