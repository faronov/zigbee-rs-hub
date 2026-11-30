//! A serial radio unplugged and plugged in again, with a pseudo-terminal
//! as the adapter: closing the master end hangs the port up as a USB
//! adapter's removal does, and a new pseudo-terminal behind the same path
//! (a symbolic link, as `/dev/serial/by-id/…`) is the adapter back.
//! Linux only: serialport cannot open a macOS pseudo-terminal (its rate
//! ioctl); the unit tests of `serial` cover the link there.

#![cfg(target_os = "linux")]

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use hub_host::serial::{Flow, LinkPort, SerialLink};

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
    // to close (the link opens the path).
    let path = unsafe {
        let p = std::ffi::CStr::from_ptr(name.as_ptr())
            .to_string_lossy()
            .into_owned();
        libc::close(slave);
        p
    };
    // SAFETY: a descriptor openpty just gave us.
    (unsafe { File::from_raw_fd(master) }, PathBuf::from(path))
}

/// `n` bytes from the master end within 5 s.
fn master_read(m: &mut File, n: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let until = Instant::now() + Duration::from_secs(5);
    while out.len() < n {
        let left = until.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "{} of {n} bytes", out.len());
        let mut pfd = libc::pollfd {
            fd: m.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one valid pollfd.
        if unsafe { libc::poll(&mut pfd, 1, left.as_millis() as libc::c_int) } > 0 {
            let mut b = [0u8; 64];
            let k = m.read(&mut b).unwrap();
            out.extend_from_slice(&b[..k]);
        }
    }
    out
}

fn recv_exact(p: &mut LinkPort, n: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let until = Instant::now() + Duration::from_secs(5);
    while out.len() < n && Instant::now() < until {
        let mut b = [0u8; 64];
        let got = p.recv(&mut b, Duration::from_millis(50)).unwrap();
        out.extend_from_slice(&b[..got]);
    }
    out
}

fn plug(slave: &Path, at: &Path) {
    let _ = std::fs::remove_file(at);
    std::os::unix::fs::symlink(slave, at).unwrap();
}

#[test]
fn an_unplugged_adapter_is_opened_again_at_its_path() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("serial-reopen-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("radio");

    let (mut m1, s1) = pty();
    plug(&s1, &path);
    let link = SerialLink::open(path.to_str().unwrap(), 115_200, Flow::None, true).unwrap();
    let (mut rx, mut tx) = (link.port(), link.port());
    m1.write_all(b"ping").unwrap();
    assert_eq!(recv_exact(&mut rx, 4), b"ping");
    tx.send(b"pong").unwrap();
    assert_eq!(master_read(&mut m1, 4), b"pong");

    // Unplugged: the port hangs up and its path is gone.
    drop(m1);
    std::fs::remove_file(&path).unwrap();
    let until = Instant::now() + Duration::from_secs(5);
    while link.status().connected {
        assert!(Instant::now() < until, "the hang-up was not noticed");
        let mut b = [0u8; 16];
        assert_eq!(rx.recv(&mut b, Duration::from_millis(50)).unwrap(), 0);
    }
    // A silent radio meanwhile: reads end empty, writes are discarded.
    tx.send(b"lost").unwrap();
    let mut b = [0u8; 16];
    assert_eq!(rx.recv(&mut b, Duration::from_millis(600)).unwrap(), 0);
    let st = link.status();
    assert!(!st.connected);
    assert!(st.lost_for.unwrap() >= Duration::from_millis(500));
    assert!(st.last_error.is_some());

    // Plugged in again (another device node behind the same path): the
    // same ends carry the new port.
    let (mut m2, s2) = pty();
    plug(&s2, &path);
    assert!(link.wait_open(Duration::from_secs(10)), "not opened again");
    let st = link.status();
    assert_eq!((st.connected, st.reopens, st.lost_for), (true, 1, None));
    m2.write_all(b"back").unwrap();
    assert_eq!(recv_exact(&mut rx, 4), b"back");
    tx.send(b"next").unwrap();
    assert_eq!(master_read(&mut m2, 4), b"next");

    link.stop();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_link_that_does_not_reopen_stays_lost() {
    let (m, s) = pty();
    let link = SerialLink::open(s.to_str().unwrap(), 115_200, Flow::None, false).unwrap();
    let mut rx = link.port();
    drop(m);
    let until = Instant::now() + Duration::from_secs(5);
    while link.lost_for().is_none() {
        assert!(Instant::now() < until, "the hang-up was not noticed");
        let mut b = [0u8; 16];
        let _ = rx.recv(&mut b, Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(700));
    let st = link.status();
    assert_eq!((st.connected, st.reopens), (false, 0));
}
