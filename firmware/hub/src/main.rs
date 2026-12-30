//! zigbee-rs-hub phase 1 on the ESP32-S3 of the Thread BR board, and of
//! the SONOFF ZBBridge-PR2 with the feature `board-pr2` (`zrh-pr2`: its
//! pins, the 16 MB safeboot table, hub mode by default; [`board`]).
//!
//! Two boot modes (see [`mode`]):
//!
//! - **bridge** (default): exactly the phase-0 `tbr-bridge` (CDC 0 ↔ H2
//!   UART with esptool auto-reset, console on CDC 1), so a desktop can still
//!   flash and talk to the H2 NCP;
//! - **hub**: the `hub-ncp` ZRHP host on UART1 (921 600 with RTS/CTS on the
//!   reserved lines, 460 800 fallback), the host store in `hubdata` (RAM if
//!   the partition is missing), the application (`hub-app`: device engine,
//!   registry) with its WebSocket JSON API on `ws://<ip>/api` once Wi-Fi is
//!   configured, the same API as JSON lines on CDC 0 (test path), console on
//!   CDC 1 with `hub …`, `wifi …` and `token` commands.
//!
//! USB recovery (`s3 usj`, 1200 bps touch, mount timeout, crash safe mode)
//! works the same in both modes.
//!
//! The coordinator backend is the feature `zrhp` (default; the board's H2
//! NCP). A remote radio over TCP (`radio`, `docs/remote-radio.md`) can
//! replace the H2: ZRHP, and EZSP with the feature `ezsp`.

// The Matter bridge's handler chain (one nested type per cluster) is deeper
// than the default query depth allows in the stack's async layout.
#![cfg_attr(feature = "matter-bridge", recursion_limit = "256")]

#[cfg(not(feature = "zrhp"))]
compile_error!("tbr-hub: select exactly one coordinator backend: feature `zrhp` (the Thread BR board's H2 NCP speaks ZRHP)");

mod board;
#[cfg(feature = "board-pr2")]
mod bringup;
#[cfg(feature = "board-pr2")]
mod buzzer;
mod esp;
mod linetest;
mod mode;
mod resources;
#[cfg(feature = "matter-bridge")]
mod matter;
#[cfg(feature = "mqtt")]
mod mqtt;
#[cfg(feature = "app")]
mod ncpflash;
#[cfg(feature = "app")]
mod net;
#[cfg(feature = "app")]
mod platform;
#[cfg(feature = "remote-radio")]
mod radio;
#[cfg(feature = "app")]
mod update;
#[cfg(feature = "app")]
mod usbapi;

use std::sync::OnceLock;
use std::sync::atomic::Ordering;
use std::time::Duration;

use hub_ncp::driver::CallOpts;
use hub_ncp::lifecycle::{FormRequest, Hub, HubConfig};
use hub_ncp::store::Store;
use hub_ncp::transport::{DynRx, DynTx};
use hub_ncp::zrhp::codec::Rest;
use hub_ncp::zrhp::msg::system::SysEcho;
use hub_core::layout::Verdict;
use log::{error, info, warn};
use tbr_bridge::{console, h2, uart, usb};
use zrh_espapp::{alloc, cpanic, cpu};

use crate::mode::Mode;

static HUB: OnceLock<Hub> = OnceLock::new();
static LAYOUT_ERROR: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
/// Why the host store is in RAM only this boot (`hub/system`
/// `storage.ram_only`, the web UI's banner).
static RAM_ONLY: OnceLock<String> = OnceLock::new();
/// The flash layout this boot found (hub mode).
static LAYOUT: OnceLock<hub_core::layout::Layout> = OnceLock::new();
#[cfg(feature = "app")]
static APP: OnceLock<hub_app::App> = OnceLock::new();
#[cfg(feature = "mqtt")]
static MQTT: OnceLock<hub_mqtt::MqttService> = OnceLock::new();
#[cfg(feature = "matter-bridge")]
static MATTER: OnceLock<Option<hub_matter::service::Service>> = OnceLock::new();
static BOOT: OnceLock<mode::Boot> = OnceLock::new();

/// The PR2's bring-up commands (`bringup`), after the common ones.
#[cfg(feature = "board-pr2")]
macro_rules! board_help {
    () => {
        "\
  pins                 GPIO levels, input/pull/function/output state of every\r
                       pad (read only; * a level changed since the last pins)\r
  pins watch [s]       list the pads whose level changes within s seconds\r
  pins ie              input buffer on for unused pads (drives nothing)\r
  led test [gpio]      blink the LEDs (GPIO5 blue, GPIO6 green) one at a time\r
  beep [ms] [hz]       sound the buzzer (GPIO14): default 200 ms at 2700 Hz,\r
                       at most 3000 ms, 200-8000 Hz (hub/identify: beeps)\r
"
    };
}
#[cfg(not(feature = "board-pr2"))]
macro_rules! board_help {
    () => {
        ""
    };
}

const HELP: &str = concat!(
    "\
hub firmware:\r
  mode                 boot mode now and persisted\r
  mode bridge|hub      persist the mode and reboot\r
  mode hub once        boot the hub once (any later reset: persisted mode)\r
  hub [status]         session, NCP, network, update state (hub mode)\r
  hub echo [n]         SYS_ECHO round trips\r
  hub flood [s] [size] [inflight]  echo flood in the background: throughput,\r
                       latency, line errors on both sides (alone: last result)\r
  hub stall reader|isr <ms> <every_ms> | off  stop the S3's H2 receive side\r
                       (reader: the host core's reads; isr: UART RX interrupts)\r
  hub line [baud|off]  the H2 line; a rate: SYS_SET_UART to it (RTS/CTS)\r
  hub form [channel]   form a network with hub-chosen parameters\r
  hub permit <s>       open joining\r
  hub fw slots         NCP A/B slots\r
  hub fw confirm       FW_CONFIRM\r
  hub ncp reset [hard] SYS_RESET, or an EN pulse (H2 only)\r
  hub ncp update       H2 firmware update through its ROM loader: staged image,\r
                       flash progress, last result (ncp/update/*, app build)\r
  hub rom              reboot into the bridge with the H2 in its ROM loader\r
                       (manual recovery: esptool on CDC 0)\r
  hub crash            panic on purpose (tests the restart after a crash)\r
  hub safeboot         reboot into the updater (safeboot layout, app build)\r
  hub cpu [ms]         CPU use per task over a window (default 2000 ms)\r
  hub atomics          lost updates of atomic adds from both cores, PSRAM and\r
                       internal RAM (Rust atomics and bare S32C1I)\r
  wifi                 Wi-Fi state and the API address (hub mode, app build)\r
  wifi set <ssid> [pw] store Wi-Fi credentials (hub mode: connect with them now)\r
  wifi clear           forget them\r
  setup                the setup access point (opens when the Wi-Fi has no\r
                       address after boot: Wi-Fi from a phone; app build)\r
  setup confirm        confirm the setup page's change (as BOOT held 3-10 s)\r
  token                the API token (generated at the first hub boot)\r
  link confirm         give the API token to the client waiting for it\r
                       (hub/link/start; as BOOT held 3-10 s)\r
  catalog              trusted definitions-catalog keys (app build)\r
  api <json>           one WebSocket API request (hub mode, app build), e.g.\r
                       {\"type\":\"devices/list\"}, {\"type\":\"devices/remove\",\r
                       \"device\":\"<id>\",\"force\":true} (at most 119 characters)\r
",
    board_help!()
);

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect()
}

fn status_text(hub: Option<&Hub>) -> String {
    #[allow(unused_mut)]
    let mut out = String::new();
    #[cfg(feature = "remote-radio")]
    {
        out += &radio::status_text();
    }
    match hub {
        Some(hub) => out += &zrhp_text(hub),
        None => out += "hub: EZSP backend\r\n",
    }
    out += &unsafe {
        format!(
            "ram: internal free {} (min {}), PSRAM {} of {}\r\n",
            esp_idf_svc::sys::heap_caps_get_free_size(esp_idf_svc::sys::MALLOC_CAP_INTERNAL),
            esp_idf_svc::sys::heap_caps_get_minimum_free_size(esp_idf_svc::sys::MALLOC_CAP_INTERNAL),
            esp_idf_svc::sys::heap_caps_get_free_size(esp_idf_svc::sys::MALLOC_CAP_SPIRAM),
            esp_idf_svc::sys::heap_caps_get_total_size(esp_idf_svc::sys::MALLOC_CAP_SPIRAM)
        )
    };
    out += &app_text();
    out
}

fn zrhp_text(hub: &Hub) -> String {
    let s = hub.status();
    let mut out = format!("hub: session {:?}, ownership {:?}\r\n", s.session, s.ownership);
    if let Some(n) = &s.ncp {
        out += &format!(
            "ncp: fw {:?} chip {} caps 0x{:X} epoch {} line {} {}\r\n",
            n.negotiated.fw,
            n.negotiated.chip,
            n.negotiated.ncp_caps,
            n.link.epoch,
            n.line.baud,
            if n.line.flow { "rts/cts" } else { "no flow" }
        );
        if let Some(i) = &n.info {
            out += &format!(
                "ncp: ieee {} flash {} KiB uart {} flow {} board {:?}\r\n",
                hex(&i.ieee_active),
                i.flash_size / 1024,
                i.uart_baud,
                i.uart_flow,
                i.board
            );
        }
    }
    if let Some(n) = &s.network {
        out += &format!("network: state {} PAN 0x{:04X} channel {}\r\n", n.state, n.pan_id, n.channel);
    }
    for slot in &s.slots {
        out += &format!("slot {}: state {} version 0x{:08X}\r\n", slot.slot, slot.state, slot.version);
    }
    let c = hub.client().counters();
    out += &format!(
        "resumes {} NCP restarts {} fw {:?} devices {} store {} link tx {} retx {} rx {} bad {}\r\n",
        s.resumes,
        s.ncp_restarts,
        s.fw,
        s.devices,
        match (s.journal.unavailable, s.store_volatile) {
            (Some(_), _) => "UNAVAILABLE (RAM)",
            (None, true) => "RAM",
            (None, false) => "hubdata",
        },
        c.tx_frames,
        c.tx_retransmissions,
        c.rx_frames,
        c.rx_bad_frame
    );
    if let Some(e) = &s.last_error {
        out += &format!("last error: {e}\r\n");
    }
    out
}

fn app_text() -> String {
    #[allow(unused_mut)]
    let mut out = String::new();
    #[cfg(feature = "app")]
    if !resources::app_allowed() {
        out += &format!("app: not started. {}\r\n", resources::wrong_image());
    }
    #[cfg(feature = "app")]
    if let Some(app) = APP.get() {
        let a = app.status();
        out += &format!(
            "app: {} devices ({} restored, {} imported), {} API sessions, registry writes {} errors {}, APS ok {} busy {} failed {} delivered {} not delivered {} unconfirmed {}, endpoint {}\r\n",
            a.devices,
            a.restored,
            a.imported,
            a.sessions,
            a.registry_writes,
            a.registry_errors,
            a.aps.accepted,
            a.aps.busy,
            a.aps.failed,
            a.aps.delivered,
            a.aps.not_delivered,
            a.aps.unconfirmed,
            if a.endpoint_registered { "registered" } else { "pending" }
        );
    }
    #[cfg(feature = "app")]
    {
        out += &format!("wifi: {}\r\n", net::STATE.lock().unwrap());
    }
    out
}

/// Long operations run off the console thread (the supervisor restarts the
/// S3 when the console loop stalls for 15 s).
fn background(name: &'static str, f: impl FnOnce(&Hub) -> Result<String, String> + Send + 'static) -> String {
    let Some(hub) = HUB.get() else {
        return "error: not in hub mode\r\n".into();
    };
    let hub = hub.clone();
    let spawned = hub_coord::thread::spawn(name, 8192, move || match f(&hub) {
        Ok(msg) => info!("{name}: {msg}"),
        Err(e) => warn!("{name}: {e}"),
    });
    match spawned {
        Ok(_) => format!("{name} started; see `hub status` and the UART0 log\r\n"),
        Err(e) => format!("error: {e}\r\n"),
    }
}

fn not_hub() -> String {
    "not in hub mode (`mode hub once`)\r\n".into()
}

fn extension(words: &[&str]) -> Option<String> {
    let boot = *BOOT.get()?;
    let hub_mode = boot.mode == Mode::Hub;
    let hub = HUB.get();
    Some(match words {
        #[cfg(feature = "board-pr2")]
        ["pins", rest @ ..] => bringup::command(rest, console_reply),
        #[cfg(feature = "board-pr2")]
        ["led", "test", rest @ ..] => bringup::led_test(rest, console_reply),
        #[cfg(feature = "board-pr2")]
        ["beep", rest @ ..] => buzzer::command(rest),
        #[cfg(feature = "matter-bridge")]
        ["matter", rest @ ..] => match (MATTER.get().and_then(Option::as_ref), rest) {
            (None, _) => "matter: starts with the hub (hub mode)\r\n".into(),
            (Some(m), ["open"]) => {
                m.open_window();
                format!("matter: commissioning window asked for ({} s)\r\n", hub_matter::service::WINDOW_S)
            }
            (Some(m), _) => m.console_text(),
        },
        ["info"] => {
            let mut s = console::info();
            s += &format!(
                "{} {}: mode {:?}{} (persisted {:?})\r\n",
                board::FIRMWARE,
                env!("CARGO_PKG_VERSION"),
                boot.mode,
                if boot.once { " once" } else { "" },
                mode::stored()
            );
            s += &format!("{}\r\n", prev_stage());
            if let Some(Some(t)) = PREV_TASKS.get() {
                s += &format!("previous boot, last stack watch (free bytes): {t}\r\n");
            }
            s += &format!("reset: {}\r\n", cpanic::reset_kind());
            if let Some(p) = cpanic::last_panic() {
                s += &format!("previous boot panicked: {p}\r\n");
            }
            if let Some(p) = cpanic::last() {
                s += &format!("last ESP-IDF panic, {p}\r\n");
            }
            s += &cpanic::alloc_failures();
            if hub.is_some() || remote() {
                s += &status_text(hub);
            }
            s
        }
        ["mode"] => {
            format!("mode {:?}{}, persisted {:?}\r\n", boot.mode, if boot.once { " (once)" } else { "" }, mode::stored())
        }
        ["mode", "hub", "once"] => {
            console_reply("rebooting into hub mode once\r\n");
            mode::restart_once(true)
        }
        ["mode", m @ ("bridge" | "hub")] => {
            let m = if *m == "hub" { Mode::Hub } else { Mode::Bridge };
            match mode::store(m) {
                Ok(()) => {
                    console_reply(&format!("mode {m:?} stored, rebooting\r\n"));
                    mode::restart()
                }
                Err(e) => format!("error: {e}\r\n"),
            }
        }
        ["hub"] | ["hub", "status"] if hub_mode && remote() => status_text(hub),
        #[cfg(feature = "app")]
        ["hub", "rom"] if esp::parked() => "error: the H2 updater has the H2 (`hub ncp update`)\r\n".into(),
        // Also on a remote radio: the bridge boots with the H2 released.
        ["hub", "rom"] if hub.is_some() || remote() => {
            console_reply("rebooting into the bridge with the H2 in its ROM loader\r\n");
            if let Some(h) = hub {
                h.shutdown();
            }
            mode::restart_once(false)
        }
        ["hub", ..] if hub.is_none() => match LAYOUT_ERROR.lock().unwrap().as_ref() {
            Some(e) => format!("hub not started: partition table does not belong to this flash ({e})\r\n"),
            None if remote() => "the hub runs on a remote radio with the EZSP backend: `hub` shows its status\r\n".into(),
            None => not_hub(),
        },
        ["hub"] | ["hub", "status"] => status_text(hub),
        ["hub", "fw", ..] if remote() => "error: the hub runs on a remote radio: its firmware is not updated by the hub\r\n".into(),
        ["hub", "ncp", "reset", "hard"] if remote() => {
            "error: no reset line to a remote radio: `hub ncp reset` resets it in software (SYS_RESET)\r\n".into()
        }
        ["hub", "stacks"] => format!("{}\r\n", tasks_snapshot()),
        ["hub", "crash"] => panic!("console: hub crash"),
        #[cfg(feature = "app")]
        ["hub", "safeboot"] => match update::hand_over(None, "console", 500) {
            Ok(()) => "rebooting into the updater (its page on port 80, upload on this USB port)\r\n".into(),
            Err(e) => format!("error: {e}\r\n"),
        },
        ["hub", "bench"] => cpu::bench(),
        ["hub", "atomics"] => cpu::atomics(),
        ["hub", "cpu", rest @ ..] => {
            let ms = rest.first().and_then(|s| s.parse().ok()).unwrap_or(2000u64).clamp(100, 30_000);
            cpu::report(Duration::from_millis(ms))
        }
        ["hub", cmd @ ("flood" | "stall" | "line"), rest @ ..] => {
            let args: Vec<&str> = std::iter::once(*cmd).chain(rest.iter().copied()).collect();
            linetest::command(hub, &args, console_reply)
        }
        ["hub", "echo", rest @ ..] => {
            let n: u32 = rest.first().and_then(|s| s.parse().ok()).unwrap_or(10).clamp(1, 200);
            let t = std::time::Instant::now();
            let mut worst = Duration::ZERO;
            hub?.client().take_latency();
            for i in 0..n {
                let data = [i as u8; 32];
                let s = std::time::Instant::now();
                let opts = CallOpts::timeout(Duration::from_secs(2));
                match hub?.client().call(&SysEcho { data: Rest(&data) }, opts) {
                    Ok(rsp) if rsp.payload.get(1..) == Some(&data[..]) => worst = worst.max(s.elapsed()),
                    Ok(_) => return Some("echo mismatch\r\n".into()),
                    Err(e) => return Some(format!("echo: {e}\r\n")),
                }
            }
            format!("echo x{n}: mean {:?} worst {worst:?}; {}\r\n", t.elapsed() / n, hub?.client().take_latency())
        }
        ["hub", "form", rest @ ..] => {
            let mut req = FormRequest::default();
            if let Some(ch) = rest.first().and_then(|c| c.parse::<u32>().ok()).filter(|c| (11..=26).contains(c)) {
                req.channel_mask = 1 << ch;
            }
            background("form", move |hub| {
                hub.form(req).map(|n| format!("PAN 0x{:04X} channel {}", n.pan_id, n.channel)).map_err(|e| e.to_string())
            })
        }
        ["hub", "permit", secs] => {
            let secs: u8 = secs.parse().unwrap_or(60);
            match hub?.permit_join(secs) {
                Ok(()) => format!("joining open for {secs} s\r\n"),
                Err(e) => format!("error: {e}\r\n"),
            }
        }
        ["hub", "fw", "slots"] => match hub?.fw_slots() {
            Ok(slots) => slots
                .iter()
                .map(|s| format!("slot {}: state {} version 0x{:08X} sha256 {}\r\n", s.slot, s.state, s.version, hex(&s.sha256)))
                .collect(),
            Err(e) => format!("error: {e}\r\n"),
        },
        ["hub", "fw", "confirm"] => match hub?.fw_confirm() {
            Ok(()) => "confirmed\r\n".into(),
            Err(e) => format!("error: {e}\r\n"),
        },
        ["hub", "ncp", "reset", rest @ ..] => match hub?.reset_ncp(rest.first() == Some(&"hard")) {
            Ok(()) => "NCP reset; the hub resumes it\r\n".into(),
            Err(e) => format!("error: {e}\r\n"),
        },
        #[cfg(feature = "app")]
        ["hub", "ncp", "update"] => ncpflash::status_text(),
        #[cfg(feature = "app")]
        ["wifi"] => format!("wifi: {}\r\n", net::STATE.lock().unwrap()),
        #[cfg(feature = "app")]
        ["catalog"] => catalog_keys(),
        #[cfg(feature = "app")]
        ["api", rest @ ..] if !rest.is_empty() => {
            zrh_espapp::console::api(APP.get(), rest, &mut |t| {
                usb::write(usb::CONSOLE, t.as_bytes(), 50);
            })
        }
        #[cfg(feature = "app")]
        ["wifi", "set", ssid, rest @ ..] if hub_mode && APP.get().is_some() => match net::configure(ssid, &rest.join(" ")) {
            Ok(()) => "stored; connecting with them now\r\n".into(),
            Err(e) => format!("error: {e}\r\n"),
        },
        ["wifi", "set", ssid, rest @ ..] => {
            let pass = rest.join(" ");
            match mode::set_str("wifi_ssid", Some(ssid)).and_then(|_| mode::set_str("wifi_pass", Some(&pass))) {
                Ok(()) => "stored; used from the next hub boot\r\n".into(),
                Err(e) => format!("error: {e}\r\n"),
            }
        }
        #[cfg(feature = "app")]
        ["wifi", "clear"] if hub_mode && APP.get().is_some() => match net::clear() {
            Ok(()) => "Wi-Fi credentials removed\r\n".into(),
            Err(e) => format!("error: {e}\r\n"),
        },
        ["wifi", "clear"] => match mode::set_str("wifi_ssid", None).and_then(|_| mode::set_str("wifi_pass", None)) {
            Ok(()) => "Wi-Fi credentials removed\r\n".into(),
            Err(e) => format!("error: {e}\r\n"),
        },
        #[cfg(feature = "app")]
        ["setup"] => match net::setup_ap() {
            Some((ssid, ip)) => format!(
                "setup access point {ssid} open: join it, open http://{ip}/; each change needs BOOT held 3-10 s (or `setup confirm`){}\r\n",
                match zrh_espapp::setup::pending() {
                    Some(what) => format!("; waiting: {what} (`setup confirm` applies it)"),
                    None if zrh_espapp::setup::waiting() => "; two requests voided each other: none counts for 2 minutes".into(),
                    None => String::new(),
                }
            ),
            None => "setup access point closed (it opens when the Wi-Fi has no address within 30 s of boot, 2 min with credentials)\r\n".into(),
        },
        #[cfg(feature = "app")]
        ["link", "confirm"] => {
            if zrh_espapp::setup::link_confirm() {
                "the waiting client gets the API token\r\n".into()
            } else {
                "nothing to confirm (no client waits for the API token, or two asked at once)\r\n".into()
            }
        }
        #[cfg(feature = "app")]
        ["setup", "confirm"] => match zrh_espapp::setup::press(0) {
            Some(what) => format!("confirmed: {what}, applied now\r\n"),
            None => "nothing to confirm (no setup page's change waits, or two requests voided each other)\r\n".into(),
        },
        ["token"] => match mode::get_str("api_token") {
            Some(t) => format!("API token: {t}\r\n"),
            None => "no token yet (generated at the first hub boot)\r\n".into(),
        },
        // The hub owns UART1 and EN/BOOT in hub mode.
        ["baud", ..] | ["flow", ..] | ["lines", ..] | ["h2", ..] | ["gpio", ..] if hub_mode => {
            "error: the hub owns the H2 UART and EN/BOOT in hub mode (`hub rom`, `mode bridge`)\r\n".into()
        }
        _ => return None,
    })
}

fn console_reply(s: &str) {
    usb::write(usb::CONSOLE, s.as_bytes(), 50);
}

fn start_hub() {
    let (_, verdict) = esp::flash_layout();
    if let Verdict::Ok(l) = verdict {
        let _ = LAYOUT.set(l);
    }
    let store = match verdict {
        Verdict::Fatal(m) => {
            error!("hub not started: the partition table does not belong to this flash ({m:?}); flash the matching table");
            *LAYOUT_ERROR.lock().unwrap() = Some(format!("{m:?}"));
            board::app_not_started();
            return;
        }
        Verdict::Foreign => {
            let _ = RAM_ONLY.set(
                "the partition table is not a hub layout (the stock table? only the app installed?): flash the release's full image with an erase".into(),
            );
            Store::volatile()
        }
        Verdict::Ok(_) => match esp::journal().map(|(f, base)| Store::open_with_base(f, base)) {
            Some(Ok(s)) => {
                info!("host store: hubdata journal {:?}", s.stats());
                s
            }
            Some(Err(e)) => {
                warn!("host store: hubdata journal unusable ({e}); RAM only");
                Store::unavailable(&e)
            }
            None => {
                warn!("host store: no usable hubdata partition; RAM only");
                let _ = RAM_ONLY.set("no usable hubdata partition".into());
                Store::volatile()
            }
        },
    };
    let mut cfg = HubConfig::default();
    resources::zrhp_stacks(&mut cfg);
    cfg.driver.host_name = format!("zigbee-rs-hub {}", env!("CARGO_PKG_VERSION"));
    // The board's lines (921 600 with RTS/CTS, then 460 800 without) and,
    // on the PR2, the rate SYS_SET_UART moves the session to.
    cfg.driver.lines = board::lines();
    cfg.driver.boost = board::boost();
    // The H2 may come without firmware, and has a USB port of its own.
    cfg.silent_resets = Some(2);
    stage(3);
    #[cfg(feature = "remote-radio")]
    if let Some(r) = radio::boot_config() {
        let Some(backend) = radio::start(r, store, cfg.driver.host_name) else {
            board::app_not_started();
            return;
        };
        stage(4);
        if resources::app_allowed() {
            start_app(backend, verdict);
        } else {
            start_wrong_image(None);
        }
        return;
    }
    // Boxed ports: the driver's code once, also with a remote radio's.
    let (rx, tx): (DynRx, DynTx) = (Box::new(esp::UartRx), Box::new(esp::UartTx));
    let hub = cpu::named(c"zrhp", || Hub::start(cfg, rx, tx, Some(Box::new(esp::H2Lines)), store, esp::rng()));
    let _ = HUB.set(hub.clone());
    stage(4);
    #[cfg(feature = "app")]
    if resources::app_allowed() {
        start_app(hub_app::Backend::zrhp(hub), verdict);
    } else {
        start_wrong_image(Some(hub));
    }
}

/// This boot runs on a remote radio (`radio`), not on the H2.
fn remote() -> bool {
    #[cfg(feature = "remote-radio")]
    return radio::boot_config().is_some();
    #[cfg(not(feature = "remote-radio"))]
    false
}

/// No PSRAM: the hub core only, plus Wi-Fi and a page that says so.
/// `hub`: the H2's host core (PTA coexistence); `None` on a remote radio.
#[cfg(feature = "app")]
fn start_wrong_image(hub: Option<Hub>) {
    board::app_not_started();
    match esp_idf_svc::hal::peripherals::Peripherals::take() {
        Ok(p) => net::start(None, p.modem, move |up| {
            platform::wifi_changed(up);
            #[cfg(feature = "remote-radio")]
            if up && let Some(l) = radio::link() {
                l.kick();
            }
            if let Some(Err(e)) = hub.as_ref().map(|h| h.set_coex(up)) {
                warn!("coex_enable {up}: {e}");
            }
        }),
        Err(e) => warn!("peripherals: {e}"),
    }
}

/// The catalog verifier's key slots.
#[cfg(feature = "app")]
fn catalog_keys() -> String {
    hub_app::catalog::KEY_SLOTS
        .iter()
        .enumerate()
        .map(|(i, k)| match k {
            Some(k) => format!("catalog key slot {i}: kid {} ed25519 {}\r\n", hex(&hub_app::catalog::key_ids()[i].1), hex(k)),
            None => format!("catalog key slot {i}: reserved (rotation)\r\n"),
        })
        .collect()
}

/// `verdict`: the partition table check (the OTA image store needs the
/// 8 MB production layout's inactive app slot).
#[cfg(feature = "app")]
fn start_app(backend: hub_app::Backend, verdict: Verdict) {
    for line in catalog_keys().lines() {
        info!("{}", line.trim_end());
    }
    let token = mode::get_str("api_token").unwrap_or_else(|| {
        let t = zrh_espapp::new_token();
        if let Err(e) = mode::set_str("api_token", Some(&t)) {
            warn!("API token not stored: {e}");
        }
        t
    });
    // The example definitions take ~90 KB decoded; a flash-backed catalog
    // and generic device support remain available without them.
    let builtin_catalog = resources::get().builtin_catalog;
    let link = std::sync::Arc::new(hub_app::LinkButton::new(board::LINK_PRESS));
    zrh_espapp::setup::set_link(link.clone());
    #[allow(unused_mut)]
    let mut app_cfg = hub_app::AppConfig {
        hub_name: format!("zigbee-rs-hub {}", env!("CARGO_PKG_VERSION")),
        api_token: token,
        stack_size: APP_STACK,
        builtin_catalog,
        #[cfg(feature = "ota")]
        ota_streams: resources::get().ota_streams,
        kept_map_bytes: resources::get().kept_map_bytes,
        passive_paths: resources::get().passive_paths,
        paths_reply_bytes: resources::get().paths_reply_bytes(),
        health_devices: resources::get().health_devices,
        health_hours: resources::get().health_hours,
        inbound: hub_app::InboundLimits::of(resources::get()),
        platform: Some(std::sync::Arc::new(platform::S3)),
        admin_stack: ADMIN_STACK,
        // `hub/link/start`: the BOOT button held 3-10 s (`net`), or `link
        // confirm` on the console.
        link: Some(link.clone()),
        ..Default::default()
    };
    // The catalog store in hubdata (banks read in place from the mapping):
    // the full catalog by default with PSRAM; the 8 MB images download it
    // themselves (TLS).
    // The whole partition mapped; of a larger one (the 16 MB table's 8 MiB)
    // the catalog's areas only (the gateways' 1 920 KiB window): the OTA
    // image store after them is read through `esp_partition`.
    let hubdata_size = zrh_espapp::flash::partition(c"hubdata").map_or(0, |p| unsafe { (*p).size });
    let window = (hubdata_size > hub_core::layout::HUBDATA_8MB).then_some(hub_core::layout::GATEWAY_HUBDATA);
    // The same HTTPS client downloads NCP releases (`ncp/update/online`).
    #[cfg(feature = "catalog-fetch")]
    let fetch = zrh_espapp::catalog::fetcher(concat!("zigbee-rs-hub/", env!("CARGO_PKG_VERSION")));
    #[cfg(feature = "catalog-fetch")]
    if let Some(f) = &fetch {
        ncpflash::set_fetch(f.fetch.clone());
    }
    let catalog = match zrh_espapp::catalog::HubData::window(c"hubdata", 0, window) {
        Ok(f) => Some(hub_app::CatalogSetup {
            full_default: resources::get().psram_bytes > 0,
            #[cfg(feature = "catalog-fetch")]
            fetch,
            ..hub_app::CatalogSetup::new(std::sync::Arc::new(std::sync::Mutex::new(
                Box::new(f) as Box<dyn hub_app::catalog::data::DataFlash>
            )))
        }),
        Err(why) => {
            app_cfg.catalog_unavailable = Some(why);
            None
        }
    };
    // The devices' OTA images: the area of hubdata of the 8 MB layout
    // (1 MiB) and the 16 MB one (6 272 KiB).
    #[cfg(feature = "ota-store")]
    if matches!(verdict, Verdict::Ok(hub_core::layout::Layout::Safeboot8 | hub_core::layout::Layout::Safeboot16)) {
        let area = hub_core::layout::HubdataMap::for_size(hubdata_size).map(|m| m.ota_store);
        match area.and_then(|a| zrh_espapp::flash::Region::find(c"hubdata", a.offset, a.size)) {
            Some(r) => app_cfg.ota_flash = hub_app::OtaFlash::new(Box::new(r)),
            None => warn!("OTA image store: no area in hubdata; streamed images only"),
        }
    }
    // The MQTT bridge connects as soon as it has the app's snapshot: lwIP
    // must exist by then, the Wi-Fi starts it later (or never, unconfigured).
    zrh_espapp::init_lwip();
    stage(5);
    let app = cpu::named(c"app", || hub_app::App::start_backend(backend, app_cfg, catalog));
    let _ = APP.set(app.clone());
    // The setup access point's page (`net`).
    zrh_espapp::setup::init(zrh_espapp::setup::Host {
        board: board::BOARD.name,
        press: board::SETUP_PRESS,
        led: board::SETUP_LED,
        set_wifi: net::configure,
        ethernet_only: None,
        net: || hub_devices::json!({"wifi": net::info()}),
    });
    // The H2's firmware through its ROM loader.
    app.add_hook(Box::new(ncpflash::NcpHook));
    // The hub's own firmware, installed by the updater (safeboot layout).
    if update::safeboot_present() {
        app.add_hook(Box::new(update::FirmwareHook));
    }
    ncpflash::after_start();
    #[cfg(feature = "mqtt")]
    let _ = MQTT.set(mqtt::start(&app, resources::get()));
    #[cfg(feature = "matter-bridge")]
    let _ = MATTER.set(matter::start(&app));
    stage(6);
    usbapi::start(app.clone());
    stage(7);
    // PTA coexistence while the Wi-Fi is up (the backend's radio control;
    // none on a remote radio).
    let radio_ctl = app.radio().cloned();
    match esp_idf_svc::hal::peripherals::Peripherals::take() {
        Ok(p) => net::start(Some(app), p.modem, move |up| {
            platform::wifi_changed(up);
            // A remote radio's link connects now, not after its retry delay.
            #[cfg(feature = "remote-radio")]
            if up && let Some(l) = radio::link() {
                l.kick();
            }
            if let Some(Err(e)) = radio_ctl.as_ref().map(|r| r.set_coex(up)) {
                warn!("coex_enable {up}: {e}");
            }
        }),
        Err(e) => warn!("peripherals: {e}"),
    }
}

/// Stack of the application thread (engine handlers, serde_json): its
/// deepest path takes 23.8 KB (`tools/check-hub-stacks.sh`, with 4 KiB
/// kept for calls through trait objects).
#[cfg(feature = "app")]
const APP_STACK: usize = 32 * 1024;

/// Stack of the maintenance job thread (network map, backup), allocated per
/// job from internal RAM.
#[cfg(feature = "app")]
const ADMIN_STACK: usize = 12 * 1024;

/// Task stack and heap watch: the free stack of every task and the free
/// internal heap go to RTC memory (every 20 ms while starting, then every
/// second), so a crash in hub mode (its log is on UART0, which the lab host
/// cannot see) leaves the last picture for `info` after the next boot.
#[unsafe(link_section = ".rtc_noinit")]
static mut TASKS: [u8; 512] = [0; 512];
const TASKS_MAGIC: &[u8; 4] = b"TSK1";
static PREV_TASKS: OnceLock<Option<String>> = OnceLock::new();

fn tasks_snapshot() -> String {
    let mut s = unsafe {
        format!(
            "t={}ms internal heap free {} (min {}), PSRAM free {}",
            esp_idf_svc::sys::esp_timer_get_time() / 1000,
            esp_idf_svc::sys::heap_caps_get_free_size(esp_idf_svc::sys::MALLOC_CAP_INTERNAL),
            esp_idf_svc::sys::heap_caps_get_minimum_free_size(esp_idf_svc::sys::MALLOC_CAP_INTERNAL),
            esp_idf_svc::sys::heap_caps_get_free_size(esp_idf_svc::sys::MALLOC_CAP_SPIRAM)
        )
    };
    unsafe {
        let n = esp_idf_svc::sys::uxTaskGetNumberOfTasks() as usize;
        let mut tasks: Vec<esp_idf_svc::sys::TaskStatus_t> = vec![core::mem::zeroed(); n + 4];
        let got = esp_idf_svc::sys::uxTaskGetSystemState(tasks.as_mut_ptr(), tasks.len() as u32, core::ptr::null_mut()) as usize;
        for t in &tasks[..got] {
            let name = core::ffi::CStr::from_ptr(t.pcTaskName).to_string_lossy();
            s += &format!(" {name}:{}", t.usStackHighWaterMark);
        }
    }
    s
}

fn load_prev_tasks() {
    // SAFETY: read at boot, before the watch thread starts writing.
    let buf = unsafe { &*(&raw const TASKS) };
    let _ = PREV_TASKS.set((&buf[..4] == TASKS_MAGIC).then(|| {
        let n = u16::from_le_bytes([buf[4], buf[5]]) as usize;
        String::from_utf8_lossy(&buf[6..6 + n.min(buf.len() - 6)]).into_owned()
    }));
}

fn watch_stacks() {
    let _ = hub_coord::thread::spawn("stack-watch", 4096, move || loop {
        let p = &raw mut TASKS;
        let text = tasks_snapshot();
        let n = text.len().min(512 - 6);
        // SAFETY: only this thread writes the buffer after start-up.
        let buf = unsafe { &mut *p };
        buf[..4].copy_from_slice(TASKS_MAGIC);
        buf[4..6].copy_from_slice(&(n as u16).to_le_bytes());
        buf[6..6 + n].copy_from_slice(&text.as_bytes()[..n]);
        // Fine-grained while starting up (where the crashes were), then 1 s.
        let up = unsafe { esp_idf_svc::sys::esp_timer_get_time() } / 1000;
        if up > HEALTHY_UPTIME_MS {
            crash_streak_reset();
            #[cfg(feature = "app")]
            set_recovery_waits(0);
        }
        std::thread::sleep(Duration::from_millis(if up < 10_000 { 20 } else { 1000 }));
    });
}

/// Start-up stage of this boot and of the previous one (RTC memory).
#[unsafe(link_section = ".rtc_noinit")]
static mut STAGE: u32 = 0;
static PREV_STAGE: OnceLock<u32> = OnceLock::new();
/// Reset reason of the last crash (written by the safe-mode boot).
#[unsafe(link_section = ".rtc_noinit")]
static mut CRASH_REASON: u32 = 0;

/// Hub restarts after a crash before the safe mode takes over.
const MAX_CRASH_RESTARTS: u32 = 3;

/// Both host lines tried (4 s each) before an H2 that never answered is
/// reset once ([`Hub::reset_if_silent`]).
const NCP_ANSWER_WAIT: Duration = Duration::from_secs(10);

/// Uptime after which a hub boot counts as healthy (ends a crash streak).
const HEALTHY_UPTIME_MS: i64 = 10 * 60 * 1000;
const STREAK_MAGIC: u32 = 0x4353_0000;

/// Consecutive crashed boots (RTC memory; `STREAK_MAGIC | n`).
#[unsafe(link_section = ".rtc_noinit")]
static mut CRASH_STREAK: u32 = 0;

fn crash_streak() -> u32 {
    let v = unsafe { (&raw const CRASH_STREAK).read_volatile() };
    if v >> 16 == STREAK_MAGIC >> 16 { v & 0xFFFF } else { 0 }
}

fn crash_streak_next() -> u32 {
    let n = crash_streak() + 1;
    unsafe { (&raw mut CRASH_STREAK).write_volatile(STREAK_MAGIC | n) };
    n
}

fn crash_streak_reset() {
    unsafe { (&raw mut CRASH_STREAK).write_volatile(STREAK_MAGIC) };
}

/// Recovery waits in a row of a crash loop with the updater broken (RTC
/// memory; `STREAK_MAGIC | n`): each is twice the last
/// (`hub_update::handoff::after_crash`); ended by a healthy run or a whole
/// updater.
#[cfg(feature = "app")]
#[unsafe(link_section = ".rtc_noinit")]
static mut RECOVERY_WAITS: u32 = 0;

#[cfg(feature = "app")]
fn recovery_waits() -> u32 {
    let v = unsafe { (&raw const RECOVERY_WAITS).read_volatile() };
    if v >> 16 == STREAK_MAGIC >> 16 { v & 0xFFFF } else { 0 }
}

#[cfg(feature = "app")]
fn set_recovery_waits(n: u32) {
    unsafe { (&raw mut RECOVERY_WAITS).write_volatile(STREAK_MAGIC | n.min(0xFFFF)) };
}

/// Free internal heap at each start-up stage (RTC memory, for the next boot).
#[unsafe(link_section = ".rtc_noinit")]
static mut STAGE_HEAP: [u32; 10] = [0; 10];
static PREV_STAGE_HEAP: OnceLock<[u32; 10]> = OnceLock::new();

fn stage(n: u32) {
    // SAFETY: plain word stores; only the main thread writes them.
    unsafe {
        (&raw mut STAGE).write_volatile(0x5354_0000 | n);
        if (n as usize) < 10 {
            let heap = esp_idf_svc::sys::heap_caps_get_free_size(esp_idf_svc::sys::MALLOC_CAP_INTERNAL) as u32;
            (*(&raw mut STAGE_HEAP))[n as usize] = heap;
        }
    }
}

fn prev_stage() -> String {
    let s = *PREV_STAGE.get().unwrap_or(&0);
    let reason = unsafe { esp_idf_svc::sys::esp_reset_reason() };
    let crash = unsafe { (&raw const CRASH_REASON).read_volatile() };
    let crash = if crash >> 16 == 0x4352 {
        format!("; last crash: reset reason {}, crash streak {}", crash & 0xFFFF, crash_streak())
    } else {
        String::new()
    };
    if s >> 16 == 0x5354 {
        let heap: String = PREV_STAGE_HEAP
            .get()
            .map(|h| h.iter().enumerate().filter(|(_, v)| **v != 0).map(|(i, v)| format!(" {i}:{v}")).collect())
            .unwrap_or_default();
        format!("previous boot reached start-up stage {}; free internal heap by stage{heap}; reset reason {reason}{crash}", s & 0xFFFF)
    } else {
        format!("reset reason {reason}{crash}")
    }
}

#[global_allocator]
static HEAP: alloc::PreferPsram = alloc::PreferPsram;

fn main() {
    esp_idf_svc::sys::link_patches();
    alloc::init();
    #[cfg(feature = "app")]
    platform::init_logger();
    #[cfg(not(feature = "app"))]
    esp_idf_svc::log::EspLogger::initialize_default();
    let _ = PREV_STAGE.set(unsafe { (&raw const STAGE).read_volatile() });
    let _ = PREV_STAGE_HEAP.set(unsafe { (&raw const STAGE_HEAP).read_volatile() });
    load_prev_tasks();
    cpanic::init();
    hub_coord::thread::set_namer(cpu::task_name);
    log::log!(
        cpanic::boot_log_level(),
        "{} {} starting (commit {}), reset: {}",
        board::FIRMWARE,
        env!("CARGO_PKG_VERSION"),
        cpanic::COMMIT,
        cpanic::reset_kind()
    );
    resources::log();
    // Only a boot whose panic handler ran crashed: a watchdog reset from
    // a debugger or flash tool is no crash (cpanic::reset_kind).
    let crashed = cpanic::crashed_last_boot();
    if crashed {
        unsafe { (&raw mut CRASH_REASON).write_volatile(0x4352_0000 | esp_idf_svc::sys::esp_reset_reason()) };
    }
    let boot = mode::boot();
    // The updater's last request, the quick resets (safeboot layout).
    #[cfg(feature = "app")]
    {
        update::init();
        update::at_boot();
    }
    // A persisted hub restarts after a crash; only a crash loop falls back
    // to the updater (safeboot layout) or the safe mode (which never
    // returns, so the crashed boot's stage survives it).
    if !crashed {
        crash_streak_reset();
    } else if boot.mode == Mode::Hub && crash_streak_next() <= MAX_CRASH_RESTARTS {
        warn!("previous boot crashed: restarting the hub ({} of {MAX_CRASH_RESTARTS})", crash_streak());
    } else {
        #[cfg(feature = "app")]
        if boot.mode == Mode::Hub && update::safeboot_present() && update::updater_unavailable() {
            // A broken updater (an install of it cut short): not it, and not
            // the safe mode for good (USB only). A wait with the USB on
            // USB-Serial-JTAG (esptool, the console: the updater can be
            // written there), twice as long each time (10 min to 4 h), then
            // the hub again: its API, between its crashes, can install the
            // updater again. A crash before the API thus costs a few starts
            // a day, not one every few seconds.
            let waits = recovery_waits();
            if let hub_update::handoff::AfterCrash::Wait(s) = hub_update::handoff::after_crash(MAX_CRASH_RESTARTS + 1, MAX_CRASH_RESTARTS, false, waits) {
                set_recovery_waits(waits + 1);
                crash_streak_reset();
                warn!("crash loop with the updater broken: {s} s with USB on USB-Serial-JTAG, then the hub again (install the updater: Settings › Firmware, or esptool)");
                tbr_bridge::recovery_window(Duration::from_secs(u64::from(s)));
                mode::restart();
            }
        }
        #[cfg(feature = "app")]
        if update::safeboot_present() && update::to_safeboot(None, "crash loop").is_ok() {
            // The updater boots it again ever more rarely while this goes on.
            update::add_failed_run();
            crash_streak_reset();
            mode::restart();
        }
        tbr_bridge::safe_mode_if_crashed();
    }
    #[cfg(feature = "app")]
    if !(update::safeboot_present() && update::updater_unavailable()) {
        set_recovery_waits(0);
    }
    unsafe { (&raw mut STAGE_HEAP).write_volatile([0; 10]) };
    stage(1);

    let _ = BOOT.set(boot);
    info!("boot mode {boot:?}");
    console::set_extension(extension, HELP);
    board::init();
    h2::init().expect("H2 EN/BOOT GPIO");

    match boot.mode {
        Mode::Bridge => {
            uart::init(tbr_bridge::pins::ROM_BAUD).expect("H2 UART");
            usb::init().expect("TinyUSB");
            tbr_bridge::start_bridge_threads();
            tbr_bridge::start_console();
            if boot.h2_rom {
                uart::flush_input();
                h2::enter_download();
                info!("H2 in ROM download mode (115200 8N1): flash it with esptool on CDC 0");
            }
        }
        Mode::Hub => {
            usb::BRIDGE_ENABLED.store(false, Ordering::SeqCst);
            h2::AUTO_LINES.store(false, Ordering::SeqCst);
            // A remote radio instead of the H2: the H2 held in reset, its
            // UART not installed.
            #[cfg(feature = "remote-radio")]
            let remote = radio::remote_at_boot();
            #[cfg(not(feature = "remote-radio"))]
            let remote = false;
            // The host link has RTS/CTS and credits; small rings also leave
            // room for the internal-RAM fallback.
            // Its event thread is a FreeRTOS task named as such.
            if !remote {
                cpu::named(c"h2-uart-ev", || uart::init_with_rings(board::BOARD.uart.line.baud, 4096, 2048)).expect("H2 UART");
            }
            usb::init().expect("TinyUSB");
            stage(2);
            watch_stacks();
            tbr_bridge::start_console();
            #[cfg(feature = "app")]
            board::start_led();
            start_hub();
        }
    }
    stage(9);
    // An image on trial after an update confirms itself once healthy.
    #[cfg(feature = "app")]
    update::confirm_when_healthy(move || match boot.mode {
        Mode::Bridge => true,
        Mode::Hub => APP.get().is_some_and(|a| (a.status().sessions > 0 || !net::info()["ip"].is_null()) && update::app_answers(a)),
    });
    #[cfg(not(feature = "app"))]
    unsafe {
        esp_idf_svc::sys::esp_ota_mark_app_valid_cancel_rollback();
    }
    tbr_bridge::wait_usb_mount();
    // An H2 left in its ROM loader (a flash in bridge mode cut short) never
    // answers the hub: one EN pulse (BOOT released) when nothing answered
    // within NCP_ANSWER_WAIT of the hub's start. Not in bridge mode; `hub
    // rom` stops the hub first; never over an NCP image being activated.
    // Never a remote radio (no reset line to it).
    if boot.mode == Mode::Hub
        && !remote()
        && let Some(hub) = HUB.get()
    {
        hub.reset_if_silent(NCP_ANSWER_WAIT);
    }
    // Returning ends the main task: ESP-IDF frees its stack
    // (CONFIG_ESP_MAIN_TASK_STACK_SIZE of internal RAM); the threads keep running.
}
