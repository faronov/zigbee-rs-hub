//! Line console on the board's console port (UART0 behind the CP2102N on
//! the Dongle-M): input read byte by byte from the ESP-IDF driver, local
//! echo, output and logs through stdout on the same driver, one command per
//! line (`help`). Improv Serial packets on the same port (the web
//! flasher's Wi-Fi setup after a USB install, `hub_core::improv`) are
//! picked out of the input and answered.

use std::io::Write;
use std::sync::OnceLock;
use std::sync::atomic::Ordering;
use std::time::Duration;

use esp_idf_svc::sys;
use hub_core::improv;
use hub_core::profile::{BoardProfile, Console};

use zrh_espapp::{cpanic, cpu};

#[cfg(feature = "files")]
use crate::{files, slots};
use crate::{board, esp, hub, led, lines, net, settings, uart};
#[cfg(feature = "ezsp")]
use crate::ncp;
#[cfg(feature = "ezsp-backend")]
use crate::{ezsp, gecko};

const HELP_HEAD: &str = "\
zigbee-rs-hub gateway console:\r
  info                 firmware, chip, memory, partitions, data region, straps,\r
                       last panics, hub status\r
  hub                  hub status: NCP backend and session, Zigbee network,\r
                       devices, store\r
  permit [s]           open joining for s seconds (default 180, 0 closes)\r
  token                the API token (WebSocket API, web UI, Home Assistant)\r
  link confirm         give the API token to the client waiting for it\r
                       (hub/link/start; as the button held 3-10 s)\r
";
#[cfg(feature = "files")]
const HELP_FILES: &str = "\
  files                what SONOFF's files partition holds (claim, copy)\r
  files claim          what claiming it would copy, or why it is refused\r
  files claim confirm  claim it by hand (the first boot claims it unless that\r
                       is refused; SONOFF's files are saved first), restart\r
  files recover [confirm] claim it again after SONOFF's firmware reformatted\r
                       it, keeping the copy of SONOFF's files; restart\r
";
#[cfg(not(feature = "files"))]
const HELP_FILES: &str = "";
const HELP_BOARD: &str = "\
  board                pins of the board profile and stored overrides\r
  board set <k=v ...>  store NCP wiring overrides (tx rx rts cts reset reset_od\r
                       baud flow fallback), applied at the next boot; the\r
                       button held at boot ignores them for that boot\r
  board clear          remove the overrides\r
  net                  Ethernet / Wi-Fi state\r
  wifi set <ssid> [pw] store Wi-Fi credentials and use them now (the station\r
                       runs when Ethernet has no address for 10 s)\r
  wifi clear           forget them (the station stops)\r
  setup                the setup access point (opens when no network comes\r
                       up after boot: Wi-Fi from a phone)\r
  setup confirm        confirm the setup page's change (as the button held\r
                       3-10 s)\r
  setup <on|off>       off: Ethernet only (no station, no setup access point)\r
";
#[cfg(not(esp_idf_spiram))]
const HELP_NET: &str = "\
  net eth <on|off>     the Ethernet driver at the next boot (off: Wi-Fi only,\r
                       more RAM for devices)\r
  wifi <on|off>        let the station run while Ethernet has no address, or\r
                       keep it off (stored, applied now)\r
";
#[cfg(esp_idf_spiram)]
const HELP_NET: &str = "";
const HELP_LED: &str = "\
  led <0-100>          LED brightness in % (stored)\r
";
#[cfg(feature = "ezsp")]
const HELP_NCP: &str = "\
  mg24                 MG24 lines and UART\r
  mg24 reset           reset the MG24 into its application (bring-up boot)\r
  mg24 bootloader      enter the Gecko bootloader, print its banner and menu,\r
                       reset back into the application (bring-up boot)\r
  mg24 ezsp info [init] ASH reset + EZSP version, stack, EUI-64, mfg tokens,\r
                       network state; `init` resumes a stored network (bring-up\r
                       boot)\r
  mg24 ezsp config [ID=v ...] ASH reset, set the given configuration\r
                       values (NCP RAM only), read every value, reset the\r
                       MG24 (bring-up boot)\r
  mg24 baud <rate>     MG24 UART rate until the next boot (bring-up boot)\r
  ncp                  the NCP backend (setting, what answered), the stored\r
                       MG24 image, the last NCP update\r
  ncp backend <auto|ezsp|zrhp> the backend from the next boot (auto: ask\r
                       the MG24)\r
  ncp flash confirm [foreign] [force] [norestore] flash the stored MG24\r
                       image through the Gecko bootloader: the network is\r
                       backed up and kept first (force: without), the hub\r
                       restarts on the new firmware and restores it\r
                       (norestore: not; a maintenance image never);\r
                       foreign: any image but a ZRHP NCP application\r
                       (SONOFF's EmberZNet, an NV clear)\r
  ncp restore confirm  restore the network kept before the last NCP update\r
  ncp log [on|off|level <0-5>] the zigbee-rs NCP's log in the hub's (stored;\r
                       on = 3, info, the default)\r
  ncp reset confirm    reset the MG24 into its application, restart the hub\r
";
#[cfg(not(feature = "ezsp"))]
const HELP_NCP: &str = "\
  ncp                  NCP lines and UART\r
  ncp log [on|off|level <0-5>] the zigbee-rs NCP's log in the hub's (stored;\r
                       on = 3, info, the default)\r
  ncp reset            reset the radio into its firmware (the ZRHP session\r
                       resumes)\r
";
#[cfg(feature = "ti-bsl")]
const HELP_BSL: &str = "\
  ncp bsl              reset the radio into its TI ROM bootloader, read its chip\r
                       ID, flash size and IEEE address, reset it back (read only)\r
  ncp update           the radio's last firmware update (Settings › Zigbee\r
                       radio firmware; ncp/update/*)\r
";
#[cfg(not(feature = "ti-bsl"))]
const HELP_BSL: &str = "";
// The EZSP-only image (`lite-ezsp`): the probes of the radio, by name.
#[cfg(all(feature = "ezsp-backend", not(feature = "ezsp")))]
const HELP_EZSP: &str = "\
  ncp bootloader       enter the radio's Gecko bootloader, print its banner and\r
                       menu, reset it back into its firmware (bring-up boot)\r
  ncp ezsp info [init] ASH reset + EZSP version, stack, EUI-64, mfg tokens,\r
                       network state; `init` resumes a stored network (bring-up\r
                       boot)\r
  ncp update           the radio's last firmware update (Settings › Zigbee\r
                       radio firmware; ncp/update/*)\r
";
#[cfg(not(all(feature = "ezsp-backend", not(feature = "ezsp"))))]
const HELP_EZSP: &str = "";
#[cfg(feature = "files")]
const HELP_STOCK: &str = "\
  stock                SONOFF's application in ota_0, and how to return to it\r
  stock confirm        give SONOFF's files back (if claimed), select ota_0 and\r
                       restart into SONOFF's firmware\r
";
#[cfg(not(feature = "files"))]
const HELP_STOCK: &str = "";
#[cfg(feature = "safeboot")]
const HELP_SAFEBOOT: &str = "\
  safeboot             restart into the updater (safeboot table): it waits\r
                       for an upload or an install on port 80\r
";
#[cfg(not(feature = "safeboot"))]
const HELP_SAFEBOOT: &str = "";
const HELP_TAIL: &str = "\
  mem                  internal heap (free, minimum, largest block) and the\r
                       Rust heap in bytes\r
  mem reset            start a new minimum and Rust heap peak\r
  mem regions          ESP-IDF's heap regions (internal RAM)\r
  cpu [ms]             CPU use per task\r
  stacks               every task's least free stack\r
  atomics              lost updates of atomic adds from both cores (PSRAM and\r
                       internal RAM; Rust atomics must lose none)\r
  restart              restart the ESP32\r
  restart bringup      restart once without the hub (the NCP UART stays free\r
                       for the bring-up commands)\r
  crash                panic on purpose (tests the crash report)\r
";

fn help() -> String {
    [HELP_HEAD, zrh_espapp::console::API_HELP, HELP_FILES, HELP_BOARD, HELP_NET, HELP_LED, HELP_NCP, HELP_BSL, HELP_EZSP, HELP_STOCK, HELP_SAFEBOOT, HELP_TAIL].concat()
}

static PORT: OnceLock<Console> = OnceLock::new();

/// Route UART0 back to its default pins (TX GPIO1, RX GPIO3, the CP2102N).
/// SONOFF's stock bootloader, which stays in place, leaves the console off
/// those pins, so without this the application's console is silent and
/// deaf. Call before anything logs.
pub fn route(console: Console) {
    if console == Console::Uart0 {
        unsafe {
            sys::uart_set_pin(0, 1, 3, -1, -1);
        }
    }
}

/// Install the console driver and route stdout through it: UART0's, or
/// the ESP32-S3's USB-Serial-JTAG (the SONOFF Dongle-MP10's only USB port;
/// the image's ESP-IDF console is on it, `CONFIG_ESP_CONSOLE_USB_SERIAL_JTAG`).
pub fn init(console: Console) {
    let _ = PORT.set(console);
    match console {
        Console::Uart0 => unsafe {
            sys::uart_driver_install(0, 512, 0, 0, core::ptr::null_mut(), 0);
            sys::uart_vfs_dev_use_driver(0);
        },
        #[cfg(esp_idf_esp_console_usb_serial_jtag)]
        Console::UsbSerialJtag => unsafe {
            let mut cfg = sys::usb_serial_jtag_driver_config_t { tx_buffer_size: 1024, rx_buffer_size: 512 };
            if sys::usb_serial_jtag_driver_install(&mut cfg) == sys::ESP_OK {
                sys::esp_vfs_usb_serial_jtag_use_driver();
            } else {
                log::warn!("console: no USB-Serial-JTAG driver: no console input");
            }
        },
        #[cfg(not(esp_idf_esp_console_usb_serial_jtag))]
        Console::UsbSerialJtag => log::warn!("console: USB-Serial-JTAG is not this image's ESP-IDF console: no console input"),
        Console::TinyUsbCdc => {}
    }
}

fn pin(p: Option<u8>) -> String {
    p.map_or("-".into(), |p| p.to_string())
}

fn board_text(b: &BoardProfile) -> String {
    let u = &b.uart;
    let mut s = format!(
        "board {} ({}), host {:?}, NCP {:?}\r\nNCP UART{}: tx {} rx {} rts {} cts {}, {} Bd{}, fallback {}\r\n",
        b.id,
        b.name,
        b.host,
        b.ncp,
        u.port,
        u.tx,
        u.rx,
        pin(u.rts),
        pin(u.cts),
        u.line.baud,
        if u.line.flow { " rts/cts" } else { "" },
        u.fallback.map_or("-".into(), |l| l.baud.to_string()),
    );
    s += &format!("NCP control: reset {:?} {} ms, loader {:?}\r\n", b.control.reset, b.control.reset_ms, b.control.loader);
    s += &format!("ethernet {:?}\r\nled {:?}\r\nbutton {:?}, console {:?}\r\n", b.ethernet, b.led, b.button, b.console);
    s += &format!("flash {} MiB, PSRAM {} MiB, layout {:?}\r\n", b.memory.flash >> 20, b.memory.psram >> 20, b.memory.layout);
    if let Some(m) = b.uart_mux {
        s += &format!("NCP UART switch: GPIO{} driven {}\r\n", m.gpio, if m.level(true) { "high" } else { "low" });
    }
    if let Some(z) = b.buzzer {
        s += &format!("buzzer: GPIO{} held {} (silent)\r\n", z.gpio, if z.level(false) { "high" } else { "low" });
    }
    if b.untested {
        s += "untested board profile: pins from vendor sources, not run on a unit\r\n";
    }
    s += &format!("overrides: {}\r\n", settings::get("board").unwrap_or_else(|| "-".into()));
    s
}

fn info_text() -> String {
    let mut s = format!(
        "zrh-gateway {}{}\r\n",
        env!("CARGO_PKG_VERSION"),
        if crate::bringup() { " (bring-up boot: no hub)" } else { "" }
    );
    for line in esp::boot_report(board()) {
        s += &line;
        s += "\r\n";
    }
    s += &format!("{}\r\n", esp::memory_report());
    s += &format!("reset: {}\r\n", cpanic::reset_kind());
    s += &format!("last ESP-IDF panic: {}\r\n", cpanic::last().unwrap_or_else(|| "none recorded".into()));
    if let Some(p) = cpanic::last_panic() {
        s += &format!("previous boot panicked: {p}\r\n");
    }
    s += &cpanic::alloc_failures();
    s += &format!("button presses: {}\r\n", led::PRESSES.load(Ordering::Relaxed));
    s += &hub::status_text();
    s
}

fn net_text() -> String {
    let n = net::STATE.lock().unwrap().clone();
    let mut s = format!("ethernet: {}\r\nwifi: {}\r\n", n.eth, n.wifi);
    for ip in [&n.eth_ip, &n.wifi_ip].into_iter().filter(|ip| !ip.is_empty()) {
        s += &format!("web UI: http://{ip}/{}\r\n", zrh_espapp::names::url().map(|u| format!(" or {u}")).unwrap_or_default());
    }
    if let Some((ssid, ip)) = n.setup_ap {
        s += &format!("setup access point: {ssid} (open), page http://{ip}/\r\n");
    }
    s
}

fn setup_text() -> String {
    let n = net::STATE.lock().unwrap().clone();
    match n.setup_ap {
        Some((ssid, ip)) => format!(
            "setup access point {ssid} open: join it, open http://{ip}/; each change needs the button held 3-10 s (or `setup confirm`){}\r\n",
            match zrh_espapp::setup::pending() {
                Some(what) => format!("; waiting: {what} (`setup confirm` applies it)"),
                None if zrh_espapp::setup::waiting() => "; two requests voided each other: none counts for 2 minutes".into(),
                None => String::new(),
            }
        ),
        None if settings::get("setup_ap").as_deref() == Some("off") => "setup access point off (Ethernet only; `setup on` undoes it)\r\n".into(),
        None => "setup access point closed (it opens when no network comes up within 30 s of boot, 2 min with Wi-Fi credentials)\r\n".into(),
    }
}

/// The NCP's lines and UART (`mg24`, `ncp` without the EZSP tools).
fn mg24_text() -> String {
    let (reset, boot) = lines::levels().unwrap_or((None, false));
    let level = |l: bool| if l { "high" } else { "low" };
    let b = board();
    format!(
        "NCP ({:?}) reset GPIO{} {}, bootloader GPIO{} {}\r\nUART {} Bd, user {:?}, overruns {}, line errors {}\r\n",
        b.ncp,
        pin(b.control.reset.map(|r| r.gpio)),
        reset.map_or("-", level),
        b.control.boot().gpio,
        level(boot),
        uart::baud(),
        uart::owner(),
        uart::OVERRUNS.load(Ordering::Relaxed),
        uart::LINE_ERRORS.load(Ordering::Relaxed),
    )
}

fn stored(r: Result<(), String>, ok: &str) -> String {
    match r {
        Ok(()) => format!("{ok}\r\n"),
        Err(e) => format!("error: {e}\r\n"),
    }
}

fn command(words: &[&str]) -> String {
    match words {
        [] => String::new(),
        ["help"] => help(),
        ["info"] => info_text(),
        ["board"] => board_text(board()),
        ["board", "set", kv @ ..] => {
            let text = kv.join(" ");
            // Checked against the shipped profile, as the next boot applies it.
            let mut b = crate::SHIPPED.get().map_or(*board(), |p| **p);
            match b.apply(&text) {
                Ok(()) => stored(settings::set("board", Some(&text)), "stored; applied at the next boot (`restart`)"),
                Err(e) => format!("error: {e}\r\n"),
            }
        }
        ["board", "clear"] => stored(settings::set("board", None), "overrides removed; the next boot uses the profile"),
        ["net"] | ["wifi"] | ["eth"] => net_text(),
        ["wifi", "set", ssid, rest @ ..] => stored(net::configure(ssid, &rest.join(" ")), "stored; used now"),
        ["wifi", "clear"] => stored(net::clear(), "Wi-Fi credentials removed"),
        ["setup"] => setup_text(),
        ["link", "confirm"] => {
            if zrh_espapp::setup::link_confirm() {
                "the waiting client gets the API token\r\n".into()
            } else {
                "nothing to confirm (no client waits for the API token, or two asked at once)\r\n".into()
            }
        }
        ["setup", "confirm"] => match zrh_espapp::setup::press(0) {
            Some(what) => format!("confirmed: {what}, applied now\r\n"),
            None => "nothing to confirm (no setup page's change waits, or two requests voided each other)\r\n".into(),
        },
        ["setup", v @ ("on" | "off")] => stored(net::set_ethernet_only(*v == "off"), &format!("setup access point {v}")),
        ["led", pct] => match pct.parse::<u8>() {
            Ok(p) if p <= 100 => {
                led::set_brightness(p);
                stored(settings::set("led", Some(pct)), &format!("LED at {p} %"))
            }
            _ => "usage: led <0-100>\r\n".into(),
        },
        #[cfg(feature = "ezsp")]
        ["mg24"] => mg24_text(),
        #[cfg(not(feature = "ezsp"))]
        ["ncp"] => mg24_text(),
        #[cfg(not(feature = "ezsp"))]
        ["ncp", "reset"] => {
            lines::reset_to_app();
            "radio reset into its firmware\r\n".into()
        }
        #[cfg(feature = "ti-bsl")]
        ["ncp", "bsl"] => crate::bsl::probe(),
        #[cfg(all(feature = "ti-bsl", not(feature = "ezsp")))]
        ["ncp", "update"] => crate::tiflash::status_text(),
        #[cfg(feature = "gecko-stream")]
        ["ncp", "update"] => crate::geckoflash::status_text(),
        #[cfg(all(feature = "ezsp-backend", not(feature = "ezsp")))]
        ["ncp", "bootloader"] => gecko::banner(board()),
        #[cfg(all(feature = "ezsp-backend", not(feature = "ezsp")))]
        ["ncp", "ezsp", "info"] => ezsp::info(false),
        #[cfg(all(feature = "ezsp-backend", not(feature = "ezsp")))]
        ["ncp", "ezsp", "info", "init"] => ezsp::info(true),
        #[cfg(not(esp_idf_spiram))]
        ["wifi", v @ ("on" | "off")] => stored(net::set_wifi_enabled(*v == "on"), &format!("Wi-Fi {v}")),
        #[cfg(not(esp_idf_spiram))]
        ["net", "eth", v @ ("on" | "off")] => {
            stored(settings::set("eth", (*v == "off").then_some("off")), &format!("Ethernet {v} from the next boot (`restart`)"))
        }
        #[cfg(feature = "ezsp")]
        ["mg24", "reset"] => match uart::owner() {
            Some(u) => format!("MG24 UART in use ({u:?})\r\n"),
            None => {
                lines::reset_to_app();
                "MG24 reset into its application\r\n".into()
            }
        },
        #[cfg(feature = "ezsp")]
        ["mg24", "bootloader"] => gecko::banner(board()),
        #[cfg(feature = "ezsp")]
        ["mg24", "ezsp", "info"] => ezsp::info(false),
        #[cfg(feature = "ezsp")]
        ["mg24", "ezsp", "info", "init"] => ezsp::info(true),
        #[cfg(feature = "ezsp")]
        ["mg24", "ezsp", "config", sets @ ..] => ezsp::config(sets),
        #[cfg(feature = "ezsp")]
        ["mg24", "baud", rate] => match rate.parse::<u32>() {
            Ok(b) if (9_600..=3_000_000).contains(&b) => match uart::claim(uart::User::Console) {
                Ok(_c) => {
                    uart::set_baud(b);
                    format!("MG24 UART at {b} Bd until the next boot (`board set baud={b}` stores it)\r\n")
                }
                Err(u) => format!("MG24 UART in use ({u:?})\r\n"),
            },
            _ => "usage: mg24 baud <9600..3000000>\r\n".into(),
        },
        #[cfg(feature = "ezsp")]
        ["ncp"] => ncp::status_text(),
        #[cfg(feature = "ezsp")]
        ["ncp", "backend", b] => match hub_app::backend::select::Setting::parse(b) {
            Some(s) => stored(ncp::set_backend(s), &format!("backend {b} from the next boot (`restart`)")),
            None if cfg!(feature = "znp") => "usage: ncp backend <auto|ezsp|zrhp|znp>\r\n".into(),
            None => "usage: ncp backend <auto|ezsp|zrhp>\r\n".into(),
        },
        #[cfg(feature = "ezsp")]
        ["ncp" | "mg24", "flash", opts @ ..] => {
            if !opts.contains(&"confirm") {
                return "`ncp flash confirm [foreign] [force] [norestore]` replaces the MG24's firmware with the stored image (`ncp` shows it)\r\n".into();
            }
            let o = ncp::StartOpts { foreign: opts.contains(&"foreign"), force: opts.contains(&"force"), restore: !opts.contains(&"norestore") };
            match ncp::start(o) {
                Ok(_) => "flashing: `ncp` shows the progress; the hub restarts when it is done\r\n".into(),
                Err(e) => format!("refused ({}): {}\r\n", e.code, e.message),
            }
        }
        ["ncp", "log", args @ ..] => hub::ncp_log(args),
        #[cfg(feature = "ezsp")]
        ["ncp", "restore", "confirm"] => match ncp::restore_request(false) {
            Ok(()) => "restoring the kept network (`ncp` shows the result)\r\n".into(),
            Err(e) => format!("refused ({}): {}\r\n", e.code, e.message),
        },
        #[cfg(feature = "ezsp")]
        ["ncp", "reset", "confirm"] => match ncp::reset_request() {
            Ok(()) => "MG24 reset; the hub restarts\r\n".into(),
            Err(e) => format!("refused ({}): {}\r\n", e.code, e.message),
        },
        #[cfg(feature = "safeboot")]
        ["safeboot"] => crate::safeboot::console(),
        #[cfg(feature = "files")]
        ["stock"] => slots::stock(false),
        #[cfg(feature = "files")]
        ["stock", "confirm"] => slots::stock(true),
        ["hub"] => hub::status_text(),
        ["permit", rest @ ..] => match rest.first().map_or(Ok(hub::BUTTON_PERMIT_S), |s| s.parse::<u32>()) {
            Ok(secs) if secs <= 254 => match hub::permit_join(secs) {
                Ok(()) => format!("permit join {secs} s requested (result in the log)\r\n"),
                Err(e) => format!("error: {e}\r\n"),
            },
            _ => "usage: permit [0-254]\r\n".into(),
        },
        ["api", rest @ ..] if !rest.is_empty() => zrh_espapp::console::api(hub::APP.get(), rest, &mut reply),
        ["token"] => match settings::get("api_token") {
            Some(t) => format!("API token: {t}\r\n"),
            None => "no token yet (generated when the hub starts)\r\n".into(),
        },
        #[cfg(feature = "files")]
        ["files"] => files::describe(),
        #[cfg(feature = "files")]
        ["files", "claim"] => files::plan(false),
        #[cfg(feature = "files")]
        ["files", "recover"] => files::plan(true),
        #[cfg(feature = "files")]
        ["files", "claim" | "recover", "confirm"] => match files::start_claim(words[1] == "recover") {
            Ok(()) => "claiming: the hub restarts when it is done (`files` shows progress)\r\n".into(),
            Err((code, msg)) => format!("refused ({code}): {msg}\r\n"),
        },
        ["restart", "bringup"] => {
            reply("restarting once without the hub\r\n");
            crate::restart_bringup()
        }
        ["cpu", rest @ ..] => {
            let ms = rest.first().and_then(|s| s.parse().ok()).unwrap_or(2000u64).clamp(100, 10_000);
            cpu::report(Duration::from_millis(ms))
        }
        ["atomics"] => cpu::atomics(),
        ["stacks"] => cpu::stacks(),
        ["mem"] => esp::mem_text(),
        ["mem", "reset"] => {
            zrh_espapp::alloc::reset_peak();
            esp::mem_text()
        }
        ["mem", "regions"] => {
            unsafe { sys::heap_caps_print_heap_info(sys::MALLOC_CAP_INTERNAL) };
            String::new()
        }
        #[cfg(esp_idf_heap_task_tracking)]
        ["mem", "tasks"] => {
            unsafe extern "C" {
                fn heap_caps_print_all_task_stat_overview(stream: *mut core::ffi::c_void);
            }
            unsafe { heap_caps_print_all_task_stat_overview(core::ptr::null_mut()) };
            String::new()
        }
        ["restart"] => {
            reply("restarting\r\n");
            crate::restart()
        }
        ["crash"] => panic!("console: crash"),
        _ => format!("unknown command {:?} (`help`)\r\n", words.join(" ")),
    }
}

pub(crate) fn reply(s: &str) {
    let mut out = std::io::stdout();
    let _ = out.write_all(s.as_bytes());
    let _ = out.flush();
}

/// One input byte (waits up to 1 s).
fn read_byte(b: &mut [u8; 1]) -> bool {
    match PORT.get() {
        Some(Console::Uart0) => unsafe { sys::uart_read_bytes(0, b.as_mut_ptr().cast(), 1, 1000) == 1 },
        #[cfg(esp_idf_esp_console_usb_serial_jtag)]
        Some(Console::UsbSerialJtag) => unsafe { sys::usb_serial_jtag_read_bytes(b.as_mut_ptr().cast(), 1, 1000) == 1 },
        _ => {
            std::thread::sleep(Duration::from_secs(1));
            false
        }
    }
}

/// Improv Serial on the console (`hub_core::improv`): Wi-Fi credentials
/// from the web flasher right after a USB install.
#[derive(Default)]
struct Improv {
    parser: improv::Parser,
    /// Credentials came: waiting for the network since.
    provisioning: Option<std::time::Instant>,
}

/// Credentials from Improv that bring no network within this long fail.
const IMPROV_CONNECT: Duration = Duration::from_secs(40);

/// A packet out, past the stdout VFS (its LF → CRLF would change the
/// packet's bytes).
fn improv_send(ty: u8, data: &[u8]) {
    let mut buf = [0u8; 300];
    if let Some(n) = improv::packet(ty, data, &mut buf) {
        improv_raw(&buf[..n]);
    }
}

fn improv_raw(b: &[u8]) {
    match PORT.get() {
        Some(Console::Uart0) => {
            let _ = std::io::stdout().flush();
            unsafe { sys::uart_write_bytes(0, b.as_ptr().cast(), b.len()) };
        }
        #[cfg(esp_idf_esp_console_usb_serial_jtag)]
        Some(Console::UsbSerialJtag) => {
            let _ = std::io::stdout().flush();
            unsafe { sys::usb_serial_jtag_write_bytes(b.as_ptr().cast(), b.len(), 100) };
        }
        _ => {}
    }
}

/// The hub's address once some interface has one (Wi-Fi first: the
/// credentials were for it).
fn improv_url() -> Option<String> {
    let n = net::STATE.lock().unwrap().clone();
    let ip = if n.wifi_up { n.wifi_ip } else if n.eth_up { n.eth_ip } else { return None };
    Some(format!("http://{ip}/"))
}

/// The current state; provisioned with the address once the network is up.
fn improv_state(command: u8) {
    match improv_url() {
        Some(url) => {
            improv_send(improv::ty::CURRENT_STATE, &[improv::state::PROVISIONED]);
            let mut buf = [0u8; 300];
            if let Some(n) = improv::rpc_result(command, &[&url], &mut buf) {
                improv_raw(&buf[..n]);
            }
        }
        None => improv_send(improv::ty::CURRENT_STATE, &[improv::state::AUTHORIZED]),
    }
}

impl Improv {
    fn packet(&mut self, ty: u8, data: &[u8]) {
        if ty != improv::ty::RPC {
            return;
        }
        match improv::command(data) {
            improv::Command::CurrentState => improv_state(improv::cmd::CURRENT_STATE),
            improv::Command::DeviceInfo => {
                let (family, version) = (esp::app_family(), env!("CARGO_PKG_VERSION"));
                let chip = match board().host {
                    hub_core::profile::HostChip::Esp32 => "ESP32",
                    hub_core::profile::HostChip::Esp32S3 => "ESP32-S3",
                };
                let mut buf = [0u8; 300];
                if let Some(n) = improv::rpc_result(improv::cmd::DEVICE_INFO, &[&family, version, chip, board().name], &mut buf) {
                    improv_raw(&buf[..n]);
                }
            }
            improv::Command::WifiSettings { ssid, password } => match net::configure(ssid, password) {
                Ok(()) => {
                    log::info!("improv: Wi-Fi {ssid:?} from the serial port");
                    improv_send(improv::ty::CURRENT_STATE, &[improv::state::PROVISIONING]);
                    self.provisioning = Some(std::time::Instant::now());
                }
                Err(e) => {
                    log::warn!("improv: {e}");
                    improv_send(improv::ty::ERROR_STATE, &[improv::error::INVALID_RPC]);
                }
            },
            improv::Command::Scan | improv::Command::Unknown(_) => improv_send(improv::ty::ERROR_STATE, &[improv::error::UNKNOWN_RPC]),
            improv::Command::Invalid => improv_send(improv::ty::ERROR_STATE, &[improv::error::INVALID_RPC]),
        }
    }

    /// Credentials given: the network up (Wi-Fi, or Ethernet, where the
    /// station is the fallback) answers them, else the time runs out.
    fn poll(&mut self) {
        let Some(since) = self.provisioning else { return };
        let n = net::STATE.lock().unwrap().clone();
        if n.wifi_up || n.eth_up {
            self.provisioning = None;
            improv_state(improv::cmd::WIFI_SETTINGS);
        } else if since.elapsed() >= IMPROV_CONNECT {
            self.provisioning = None;
            improv_send(improv::ty::ERROR_STATE, &[improv::error::UNABLE_TO_CONNECT]);
            improv_send(improv::ty::CURRENT_STATE, &[improv::state::AUTHORIZED]);
        }
    }
}

/// Run the console on the calling thread.
pub fn run() -> ! {
    let mut line = Vec::new();
    let mut b = [0u8; 1];
    let mut improv = Improv::default();
    reply("\r\nzigbee-rs-hub gateway console (`help`)\r\n> ");
    loop {
        improv.poll();
        if !read_byte(&mut b) {
            continue;
        }
        let text: Vec<u8> = match improv.parser.push(b[0]) {
            improv::Input::Text(t) => t.to_vec(),
            improv::Input::Held => continue,
            improv::Input::Packet(ty, data) => {
                let data = data.to_vec();
                improv.packet(ty, &data);
                continue;
            }
        };
        for c in text {
            key(&mut line, c);
        }
    }
}

/// One byte of console input.
fn key(line: &mut Vec<u8>, c: u8) {
    match c {
        b'\r' | b'\n' => {
            reply("\r\n");
            let text = String::from_utf8_lossy(line).into_owned();
            line.clear();
            let words: Vec<&str> = text.split_whitespace().collect();
            reply(&command(&words));
            reply("> ");
        }
        0x08 | 0x7F => {
            if line.pop().is_some() {
                reply("\x08 \x08");
            }
        }
        c if (0x20..0x7F).contains(&c) && line.len() < 256 => {
            line.push(c);
            reply(core::str::from_utf8(&[c]).unwrap_or(""));
        }
        _ => {}
    }
}
