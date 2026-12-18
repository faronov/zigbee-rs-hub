//! The Linux host as the hub application's [`Platform`](hub_app::Platform):
//! `hub/system` facts of the process and the host, the API token in the
//! data directory, `hub/reboot` as a restart of the daemon, the log tail,
//! the previous run's panic ([`crate::crash`]), the room on the data
//! directory's file system ([`crate::space`]: `disk`, checked before a
//! download or an upload is written). No Wi-Fi settings, boot modes or core
//! dumps: the host owns those (`hub/info` `maintenance` lists `logs`,
//! `reboot`, `crash` and, with a generated token, `token_rotate`); the
//! hub's own update is [`crate::selfupdate`]'s, off unless configured. The
//! radio is the configuration's: no `radio` (`hub/radio/set` is refused).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use hub_ncp::lifecycle::Rng;
use serde_json::{Value as J, json};

use crate::logger::LOGS;

/// Stop and restart requests (signals, `hub/reboot`).
#[derive(Default)]
pub struct Control {
    pub stop: Arc<AtomicBool>,
    pub restart: AtomicBool,
}

impl Control {
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// The platform.
pub struct Linux {
    pub started: Instant,
    pub rng: Rng,
    pub control: Arc<Control>,
    /// Where a rotated token goes; `None`: the token is configured.
    pub token_file: Option<PathBuf>,
    pub data_dir: PathBuf,
    pub wifi_channel: Option<u8>,
    /// The radio and its backend (`hub/system` `radio`).
    pub radio: Arc<dyn Fn() -> J + Send + Sync>,
    /// This run's ID (`hub/system` `boot_id`; a crash record keeps it).
    pub boot_id: u32,
    /// The previous run's panic, until the app takes it.
    pub crash: Mutex<Option<hub_app::crash::Report>>,
    /// Its run's boot ID (its file is removed once the app keeps it).
    pub crash_boot: Option<String>,
    /// The previous run ended in a panic.
    pub crashed: bool,
    /// Free space on the data directory's file system.
    pub space: crate::space::Space,
    /// What the hub downloads and updates on its own (`hub/system`
    /// `updates`).
    pub updates: J,
    /// The hub's own update (`hub/system` `firmware`).
    pub firmware: Option<crate::selfupdate::SelfUpdate>,
}

/// `uname`: kernel release and host name.
fn uname() -> (String, String) {
    // SAFETY: uname fills the zeroed struct; the fields are NUL-terminated.
    unsafe {
        let mut u: libc::utsname = std::mem::zeroed();
        if libc::uname(&mut u) != 0 {
            return (String::new(), String::new());
        }
        let s = |f: &[libc::c_char]| {
            std::ffi::CStr::from_ptr(f.as_ptr())
                .to_string_lossy()
                .into_owned()
        };
        (s(&u.release), s(&u.nodename))
    }
}

/// The process's resident memory in KiB (Linux `/proc`).
fn rss_kib() -> Option<u64> {
    let s = std::fs::read_to_string("/proc/self/status").ok()?;
    s.lines()
        .find_map(|l| l.strip_prefix("VmRSS:"))?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

/// How the daemon was started: the Home Assistant add-on, a container, a
/// systemd service.
pub fn runtime() -> &'static str {
    if std::env::var_os("SUPERVISOR_TOKEN").is_some() {
        "home-assistant-add-on"
    } else if std::path::Path::new("/.dockerenv").exists()
        || std::env::var_os("container").is_some()
    {
        "container"
    } else if std::env::var_os("INVOCATION_ID").is_some() {
        "systemd"
    } else {
        "process"
    }
}

impl hub_app::Platform for Linux {
    fn system(&self) -> J {
        let (kernel, hostname) = uname();
        json!({
            "version": format!("zigbee-rs-hub {}", env!("CARGO_PKG_VERSION")),
            "uptime_s": self.started.elapsed().as_secs(),
            "mode": "linux",
            "host": {
                "os": std::env::consts::OS,
                "arch": std::env::consts::ARCH,
                "kernel": kernel,
                "hostname": hostname,
                "runtime": runtime(),
            },
            "process": {"pid": std::process::id(), "rss_kib": rss_kib()},
            "data_dir": self.data_dir.display().to_string(),
            "radio": (self.radio)(),
            "crash": {"crashed": self.crashed},
            "disk": self.space.json(&self.data_dir),
            "updates": self.updates,
            "firmware": self.firmware.as_ref().map(|f| f.status()),
        })
    }
    fn storage_room(&self, what: &str, bytes: u64) -> Result<(), String> {
        self.space.check(&self.data_dir, what, bytes)
    }
    fn wifi_channel(&self) -> Option<u8> {
        self.wifi_channel
    }
    fn save_token(&self, token: &str) -> Result<(), String> {
        let path = self
            .token_file
            .as_ref()
            .ok_or("the token is set in the configuration (token, ZRH_TOKEN): change it there")?;
        crate::data::write_atomic(path, token.as_bytes(), 0o600)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        crate::crash::secret(token);
        log::info!("API token rotated (saved in {})", path.display());
        Ok(())
    }
    fn reboot(&self) -> Result<(), String> {
        log::info!("restart requested (hub/reboot)");
        self.control.restart.store(true, Ordering::SeqCst);
        // After the reply went out.
        let control = self.control.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(500));
            control.stop();
        });
        Ok(())
    }
    fn random(&self, buf: &mut [u8]) {
        (self.rng)(buf)
    }
    fn logs(&self, max: usize) -> Vec<String> {
        LOGS.lines(max)
    }
    fn take_crash(&self) -> Option<hub_app::crash::Report> {
        self.crash.lock().unwrap_or_else(|p| p.into_inner()).take()
    }
    fn crash_stored(&self) {
        crate::crash::remove(&self.data_dir, self.crash_boot.as_deref());
    }
    fn firmware(&self) -> Option<hub_app::crash::Firmware> {
        Some(crate::crash::firmware().clone())
    }
    fn boot_id(&self) -> Option<u32> {
        Some(self.boot_id)
    }
    fn features(&self) -> Vec<&'static str> {
        let mut f = vec!["logs", "reboot", "crash"];
        if self.token_file.is_some() {
            f.push("token_rotate");
        }
        f
    }
}
