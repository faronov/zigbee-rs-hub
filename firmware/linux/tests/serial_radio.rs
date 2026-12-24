//! A serial radio unplugged and plugged in again, with a pseudo-terminal
//! as the adapter (closing its master end hangs the port up as a USB
//! adapter's removal does) behind a symbolic link (as
//! `/dev/serial/by-id/…`): the daemon opens the path again when a new
//! adapter is behind it, and exits with a failure when none comes back in
//! time, for its service manager to start it again. Linux only (serialport
//! cannot open a macOS pseudo-terminal).

#![cfg(target_os = "linux")]

use std::fs::File;
use std::io::Read;
use std::net::{TcpListener, TcpStream};
use std::os::fd::{AsRawFd, FromRawFd};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn binary() -> PathBuf {
    std::env::var_os("ZRH_SMOKE_BIN").map_or_else(
        || PathBuf::from(env!("CARGO_BIN_EXE_zigbee-rs-hub")),
        PathBuf::from,
    )
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// A pseudo-terminal: its master end and the path of its slave.
fn pty() -> (File, PathBuf) {
    let (mut master, mut slave) = (0, 0);
    let mut name = [0 as libc::c_char; 128];
    // SAFETY: openpty fills the two descriptors and the NUL-terminated name
    // (128 bytes are more than its longest).
    let r = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            name.as_mut_ptr(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    assert_eq!(r, 0, "openpty: {}", std::io::Error::last_os_error());
    // SAFETY: openpty NUL-terminated the name; the slave descriptor is ours
    // to close (the daemon opens the path), and the master's is not to be
    // inherited by the daemon (it would keep the terminal from hanging up).
    let path = unsafe {
        let p = std::ffi::CStr::from_ptr(name.as_ptr())
            .to_string_lossy()
            .into_owned();
        libc::close(slave);
        libc::fcntl(master, libc::F_SETFD, libc::FD_CLOEXEC);
        p
    };
    // SAFETY: a descriptor openpty just gave us.
    (unsafe { File::from_raw_fd(master) }, PathBuf::from(path))
}

fn plug(slave: &Path, at: &Path) {
    let _ = std::fs::remove_file(at);
    std::os::unix::fs::symlink(slave, at).unwrap();
}

/// Whether the daemon writes to the radio (the EZSP host's resets) within
/// `within`.
fn hears(m: &mut File, within: Duration) -> bool {
    let until = Instant::now() + within;
    loop {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return false;
        }
        let mut pfd = libc::pollfd {
            fd: m.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one valid pollfd.
        if unsafe { libc::poll(&mut pfd, 1, left.as_millis() as libc::c_int) } > 0 {
            let mut b = [0u8; 256];
            if matches!(m.read(&mut b), Ok(n) if n > 0) {
                return true;
            }
        }
    }
}

/// The daemon's log once it has `what` (within `within`).
fn log_with(dir: &Path, what: &str, within: Duration) -> String {
    let until = Instant::now() + within;
    loop {
        let text = std::fs::read_to_string(dir.join("log")).unwrap_or_default();
        if text.contains(what) || Instant::now() >= until {
            return text;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn wait_exit(child: &mut Child, within: Duration) -> Option<std::process::ExitStatus> {
    let until = Instant::now() + within;
    while Instant::now() < until {
        if let Some(st) = child.try_wait().unwrap() {
            return Some(st);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    None
}

#[test]
fn an_unplugged_radio_is_opened_again_or_the_daemon_exits() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("serial-radio-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let radio = dir.join("radio");
    let (mut m1, s1) = pty();
    plug(&s1, &radio);
    let port = free_port();
    let log = File::create(dir.join("log")).unwrap();
    let mut child = Command::new(binary())
        .args([
            "--backend",
            "ezsp",
            "--exit-on-radio-loss",
            "4",
            "--log-level",
            "debug",
            "--radio",
        ])
        .arg(&radio)
        .arg("--data-dir")
        .arg(dir.join("data"))
        .arg("--listen")
        .arg(format!("127.0.0.1:{port}"))
        .env_remove("ZRH_CONFIG")
        .stdout(Stdio::null())
        .stderr(log)
        .spawn()
        .expect("zigbee-rs-hub");
    let until = Instant::now() + Duration::from_secs(30);
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < until, "no HTTP server");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        hears(&mut m1, Duration::from_secs(15)),
        "nothing sent to the radio"
    );

    // Unplugged, back 1.5 s later behind the same path: opened again, the
    // daemon goes on.
    drop(m1);
    std::fs::remove_file(&radio).unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    let (mut m2, s2) = pty();
    plug(&s2, &radio);
    let text = log_with(&dir, "open again", Duration::from_secs(10));
    assert!(text.contains("open again"), "not opened again:\n{text}");
    // The EZSP host's resets reach the new port (one every 3.2 s while
    // it starts, then after its growing delay).
    let heard = hears(&mut m2, Duration::from_secs(40));
    let text = std::fs::read_to_string(dir.join("log")).unwrap();
    assert!(heard, "nothing sent to the radio opened again:\n{text}");
    assert!(
        child.try_wait().unwrap().is_none(),
        "the daemon exited:\n{text}"
    );

    // Unplugged for good: the daemon exits with a failure after 4 s.
    drop(m2);
    std::fs::remove_file(&radio).unwrap();
    let st = wait_exit(&mut child, Duration::from_secs(30));
    let text = std::fs::read_to_string(dir.join("log")).unwrap();
    let Some(st) = st else {
        let _ = child.kill();
        panic!("still running 30 s after the radio was unplugged:\n{text}");
    };
    assert_eq!(st.code(), Some(1), "{text}");
    assert!(text.contains("lost for"), "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The thread `name` of process `pid`.
#[cfg(feature = "sim")]
fn thread_of(pid: u32, name: &str) -> Option<i32> {
    std::fs::read_dir(format!("/proc/{pid}/task"))
        .ok()?
        .flatten()
        .find(|t| {
            std::fs::read_to_string(t.path().join("comm")).is_ok_and(|c| c.trim_end() == name)
        })?
        .file_name()
        .to_str()?
        .parse()
        .ok()
}

/// A TI Z-Stack stick on a serial port (`--backend znp`): the simulated
/// Z-Stack NCP behind a pseudo-terminal, the daemon's ZNP backend on the
/// port's link. Stopped by a SIGTERM that the thread reading the port
/// gets: its wait unblocks every signal, so now and then it takes the one
/// sent to the process.
#[cfg(feature = "sim")]
#[test]
fn a_z_stack_stick_on_a_serial_port() {
    use hub_znp::Transport;
    use std::io::Write;
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("serial-znp-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (mut master, slave) = pty();
    let (sim, mut ncp, _clock) = hub_znp::sim::Sim::new(hub_znp::sim::SimConfig::default());
    sim.set_pace(Some(1));
    // The stick's UART: what the daemon writes goes to the NCP, its
    // answers back. Until the daemon opens the slave, the master reads EIO
    // (a hang-up): it waits, and keeps the pseudo-terminal (closing the
    // master would remove it).
    std::thread::spawn(move || {
        let mut b = [0u8; 256];
        loop {
            let mut pfd = libc::pollfd {
                fd: master.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: one valid pollfd.
            if unsafe { libc::poll(&mut pfd, 1, 5) } > 0 {
                match master.read(&mut b) {
                    Ok(n) if n > 0 => ncp.write_all(&b[..n]).unwrap(),
                    _ => std::thread::sleep(Duration::from_millis(10)),
                }
            }
            let n = ncp.read(&mut b, Duration::from_millis(5)).unwrap_or(0);
            if n > 0 {
                let _ = master.write_all(&b[..n]);
            }
        }
    });
    let port = free_port();
    let mut child = Command::new(binary())
        .args([
            "--backend",
            "znp",
            "--token",
            "serial-znp-test-token",
            "--radio",
        ])
        .arg(&slave)
        .arg("--data-dir")
        .arg(dir.join("data"))
        .arg("--listen")
        .arg(format!("127.0.0.1:{port}"))
        .env_remove("ZRH_CONFIG")
        .stdout(Stdio::null())
        .stderr(File::create(dir.join("log")).unwrap())
        .spawn()
        .expect("zigbee-rs-hub");
    let until = Instant::now() + Duration::from_secs(60);
    let mut ws = loop {
        if let Ok((c, _)) = tungstenite::connect(format!("ws://127.0.0.1:{port}/api")) {
            break c;
        }
        let log = std::fs::read_to_string(dir.join("log")).unwrap_or_default();
        assert!(Instant::now() < until, "no API:\n{log}");
        std::thread::sleep(Duration::from_millis(100));
    };
    type Ws = tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<TcpStream>>;
    fn next(ws: &mut Ws) -> serde_json::Value {
        loop {
            if let tungstenite::Message::Text(t) = ws.read().unwrap() {
                return serde_json::from_str(&t).unwrap();
            }
        }
    }
    fn call(ws: &mut Ws, id: u64, ty: &str) -> serde_json::Value {
        let req = serde_json::json!({"id": id, "type": ty});
        ws.send(tungstenite::Message::text(req.to_string()))
            .unwrap();
        loop {
            let v = next(ws);
            if v["type"] == "result" && v["id"] == id {
                return v["result"].clone();
            }
        }
    }
    assert_eq!(next(&mut ws)["type"], "auth_required");
    let auth = serde_json::json!({"type": "auth", "token": "serial-znp-test-token"});
    ws.send(tungstenite::Message::text(auth.to_string()))
        .unwrap();
    assert_eq!(next(&mut ws)["type"], "auth_ok");
    let mut id = 0;
    let net = loop {
        id += 1;
        let net = call(&mut ws, id, "network/info");
        if net["state"] == "up" {
            break net;
        }
        let log = std::fs::read_to_string(dir.join("log")).unwrap_or_default();
        assert!(Instant::now() < until, "{net}\n{log}");
        std::thread::sleep(Duration::from_millis(200));
    };
    assert!(net["ext_pan_id"].is_string(), "{net}");
    let sys = call(&mut ws, id + 1, "hub/system");
    assert_eq!(sys["radio"]["backend"], "znp", "{sys}");
    assert_eq!(sys["radio"]["serial"]["connected"], true, "{sys}");
    let reader = thread_of(child.id(), "znp-worker").expect("the thread that reads the port");
    // SAFETY: tgkill(2) on a thread of our own child.
    let sent = unsafe {
        libc::syscall(
            libc::SYS_tgkill,
            child.id() as libc::pid_t,
            reader,
            libc::SIGTERM,
        )
    };
    assert_eq!(sent, 0, "tgkill: {}", std::io::Error::last_os_error());
    let st = wait_exit(&mut child, Duration::from_secs(60));
    if st.is_none() {
        let _ = child.kill();
    }
    let log = std::fs::read_to_string(dir.join("log")).unwrap_or_default();
    assert!(
        st.is_some_and(|s| s.success()),
        "{st:?} (None: still running 60 s after SIGTERM)\n{log}"
    );
    drop(sim);
    let _ = std::fs::remove_dir_all(&dir);
}
