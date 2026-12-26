//! `hubctl`: the zigbee-rs-hub host core on a desktop.
//!
//! The same `hub-ncp` code the ESP32-S3 runs, talking to the real H2 NCP
//! through the phase-0 USB bridge (`tbr-bridge`, CDC 0), or to the
//! simulated NCP (`--sim`) for a fast development loop.
//!
//! ```text
//! hubctl --serial /dev/cu.usbmodem<MAC>1 --read-only status
//! hubctl --sim form --channel <11-26>
//! hubctl --serial … --store hubdata.bin fw-update ncp.bin --version 0x00010100
//! hubctl --backend znp --serial /dev/cu.usbserial-0001 --store hubdata.bin serve
//! hubctl --tcp 192.168.1.20:6638 --baud 115200 serve
//! hubctl --tcp slzb-06.local probe
//! ```
//!
//! `--write-chunk N` writes a frame to a serial radio in pieces of at most
//! N bytes (`auto`, the default: 64 on a SEGGER J-Link VCOM found through
//! Linux's `/dev/serial/by-id` and sysfs, such as the nRF52840 DK's; else
//! whole frames).
//!
//! `--tcp` runs on a remote radio behind a serial-over-TCP bridge (ESPHome
//! `stream_server`, XZG/ZigStar, Tasmota; `docs/remote-radio.md`), ZRHP or
//! (`--backend ezsp|znp`, `serve`) EZSP or Z-Stack. `probe` asks the radio
//! on `--serial` or `--tcp` what it runs (`auto`'s probes) and prints it as
//! JSON.
//!
//! The bridge follows the host's line coding (921 600 by default here) and
//! does RTS/CTS towards the H2 itself; opening the port asserts DTR and
//! RTS, which leaves the H2 running (esptool auto-reset mapping).

mod ota;
mod platform;
mod push;
mod store;

use hub_host::serial::{BridgeLines, MAX_WRITE_CHUNK, SerialRx, SerialTx, WriteChunk};
use hub_host::server as serve;
use hub_host::{simdev, simdev_z2m};
use hubctl::import;

use std::io::{self, Read};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use hub_ncp::driver::{CallOpts, Message, SessionState};
use hub_ncp::fw::{FileSource, FwImage};
use hub_ncp::lifecycle::{FormRequest, Hub, HubConfig, HubStatus, ResumePolicy, Rng};
use hub_ncp::sim::SimNcp;
use hub_ncp::store::{FileFlash, JOURNAL_BYTES, SECTOR, Store};
use hub_ncp::transport::{Line, PortTx, pipe};
use hub_ncp::zrhp::codec::Rest;
use hub_ncp::zrhp::msg::ids;
use hub_ncp::zrhp::msg::system::{SysEcho, capacity};

const USAGE: &str = "\
usage: hubctl (--serial PATH [--baud N] [--write-chunk N] | --tcp HOST[:PORT] [--baud N] | --sim [--sim-demo] [--sim-devices | --sim-z2m-devices | --sim-ts011f] [--sim-ota] [--sim-unsupported ID,…] [--sim-crash]) [--store FILE] [--ota-store FILE] [--read-only] [--hold-trial] [-v|-vv] COMMAND
       hubctl --backend ezsp (--sim [--sim-devices] [--sim-crash] | --tcp HOST[:PORT] [--baud N]) [--store FILE] [--ota-store FILE] [-v|-vv] serve …
       hubctl --backend znp (--serial PATH [--baud N] [--write-chunk N] [--no-reset] [--znp-trace] | --tcp HOST[:PORT] [--baud N] | --sim [--sim-devices]) [--sim-crash] [--store FILE] [--ota-store FILE] [-v|-vv] serve …
       hubctl (--serial PATH | --tcp HOST[:PORT]) [--baud N] [-v|-vv] probe [--reset]
commands:
  status                    session, NCP, network, slots, counters (default)
  echo [N] [--echo-size B] [--echo-depth D]
                            N SYS_ECHO round trips (latency) of B bytes (default
                            32, at most 64: SYS_ECHO's limit), D in flight at
                            once (default 1; the host batches them into one
                            frame: larger frames); stops at the first failure
  soak SECS [--echo-size B] [--echo-depth D]
                            echoes for SECS; NCP resets are resumed
                            transparently; a summary: rounds, failures,
                            latency, the frames written and both ends' link
                            counters (bad frames, NAKs, retransmissions)
  form [--channel N]        form a network with hub-chosen PAN ID, EPID and key
  permit SECS               open joining (whole network)
  listen SECS               print NCP events
  fw-slots                  FW_GET_SLOTS
  fw-update FILE --version 0xMMmmrrrr
                            stream FILE into the inactive slot, trial boot, confirm
                            (--hold-trial: leave the trial image unconfirmed;
                            a reset then rolls the NCP back)
  fw-confirm                FW_CONFIRM
  reset [--hard]            SYS_RESET, or an EN pulse through the bridge's DTR/RTS
  serve [--listen ADDR] [--token T] [--for SECS] [--wifi-channel N]
                [--hubdata FILE] [--catalog-key HEX] [--catalog-fetch]
                            the hub application (device engine, registry in the
                            store) with its WebSocket JSON API and the web UI
                            (default 127.0.0.1:8099, token from HUB_TOKEN or
                            random); --wifi-channel: the Wi-Fi channel the
                            energy-scan advice avoids; the catalog store in a
                            1 MiB hubdata image (FILE, or RAM); an extra
                            trusted signing key (raw Ed25519, hex);
                            --catalog-fetch: the hub downloads the catalog
                            itself (HTTPS, pinned roots), as the Linux hub;
                            --ota-store FILE: the OTA images' area (512 KiB,
                            RAM without it)
                [--mqtt HOST[:PORT]] [--mqtt-base TOPIC] [--mqtt-discovery]
                [--mqtt-user U --mqtt-password P] [--mqtt-settings FILE]
                            the Zigbee2MQTT-compatible MQTT bridge (plain
                            MQTT over TCP): --mqtt enables it with this
                            broker; settings persist in FILE (default RAM)
                            and can be changed over the API (mqtt/config/set)
coordinator backend:
  --backend zrhp|ezsp|znp   zrhp (default): the ZRHP host core; ezsp: the hub app
                            on the EZSP backend, with --sim its simulated
                            EmberZNet NCP (EZSP 13, a network already formed)
                            or --tcp a remote one; znp: the hub app on the ZNP
                            backend, a TI Z-Stack 3.x.0 coordinator on --serial
                            (115 200 baud by default; the stick is reset
                            through RTS with DTR released, as TI ROM bootloader
                            sticks are wired, unless --no-reset; --znp-trace
                            logs the MT bytes), behind a TCP bridge (--tcp: an
                            SLZB-06 or UZG-01 with Z-Stack; no reset line) or
                            its simulated NCP (--sim, a network already
                            formed); serve only, --sim-devices as below
serial radio:
  --write-chunk N           write a frame in pieces of at most N bytes, one
                            write each (0: whole frames, up to 4096); auto
                            (default): 64 on a SEGGER J-Link VCOM (the
                            nRF52840 DK's; it corrupts longer USB transfers
                            while its mass storage is on), found on Linux by
                            /dev/serial/by-id or the USB vendor 0x1366 in
                            sysfs; elsewhere whole frames
probe:
  probe [--reset]           ask the radio on --serial (--baud, default 115 200)
                            or --tcp what it runs, as the Linux daemon's
                            backend auto does (EZSP, ZRHP, then Z-Stack;
                            nothing written, no reset unless --reset: DTR/RTS
                            first, the SONOFF ZBDongle-E/-P's circuit) and
                            print it as JSON: backend, firmware, version
                            (Z-Stack: SYS_VERSION), ieee, the probes; exit
                            status 1 when nothing answered
remote radio:
  --tcp HOST[:PORT]         the radio behind a serial-over-TCP bridge (port
                            6638 by default), raw bytes; --baud: the bridge's
                            UART rate if known (ZRHP paces its link by it);
                            no hardware reset (`reset --hard` is refused)
simulated NCP:
  --sim-demo                form on channel 15 and add a small mesh (routers
                            answering Mgmt_Lqi/Mgmt_Rtg) for the network map
  --sim-devices             two On/Off plugs and a temperature sensor that
                            answer the hub (interview, reads, commands; the
                            sensor reports every 15 s), e.g. for automations;
                            serve adds the requests sim/join {device, how:
                            association|secured|tc, nwk, denied} or {partial:
                            true} (a new plug whose interview ends partial),
                            sim/announce {device, nwk}, sim/leave {device,
                            rejoin, aged_out (ZRHP: the child timed out)}
                            (every backend; Z-Stack does not say how, the ZNP
                            backend reports a join while joining is open,
                            else a secured rejoin)
  --sim-z2m-devices         instead: form on channel 15 and join four simulated
                            devices (sensor, light, plug, remote) that answer
                            the interview and commands and report; the remote
                            presses a button every 10 s (Zigbee2MQTT names,
                            for the MQTT bridge)
  --sim-ts011f              --sim-z2m-devices and a Tuya TS011F plug
                            (_TZ3000_gjnozsaz, metering) whose definition is
                            in the catalog's shards only (catalog-push)
  --sim-ota                 a device with an OTA client (0x6D6B/0x0102,
                            version 0x00010000) joins and queries
  --sim-unsupported IDS     answer these message IDs UNSUPPORTED_COMMAND, e.g.
                            0x0106,0x0108 (no energy scan / TX power, like the
                            current NCP image)
  --sim-crash               hub/system reports a crashed previous boot (reset
                            reason 4, panic, crash streak 1)
also, without a hub:
  hubctl ws-call URL --token T [--listen SECS] JSON...
                            authenticate, send requests, print the frames
  hubctl mqtt-broker [--listen ADDR] [--user U --password P]
                            a small MQTT broker for local tests (default
                            127.0.0.1:1883; not for production)
    hubctl catalog-push URL --token T [--from BASE_URL | --dir DIR] [--no-fetch]
                            upload the signed catalog to the hub: manifest,
                            then the bank and web tools it wants, then the
                            shards of devices that resolve to generic only
                            (from the hub's mirror setting, another URL or a
                            release directory)
  hubctl ota-upload URL --token T FILE [--name N] [--min-file-version V]
                 [--max-file-version V] [--replace]
                            upload a Zigbee OTA file to the hub (4 KiB chunks;
                            run again to continue an interrupted upload)
  hubctl ota-stream URL --token T FILE [--device ID]
                            serve a Zigbee OTA file on demand (no storage on the
                            hub); with --device start that device's upgrade and
                            exit when it runs the new version
  hubctl ota-make IMAGE OUT --manufacturer 0xMMMM --image-type 0xTTTT
                 --version 0xVVVVVVVV [--label TEXT] [--hw MIN-MAX]
                            wrap a firmware image into a Zigbee OTA file
  hubctl catalog-verify FILE...
                            check catalog banks (.zdb) and manifest.cose with
                            the firmware's trusted keys
  hubctl store export STORE [--out FILE]
  hubctl store import STORE FILE
                            a store file's (--store) key/value records as a
                            portable JSON document: device records as their
                            JSON snapshots, last values as JSON, kept network
                            backups as their files (stored compact again by
                            import), other values as text or hex; not the
                            network or frame-counter records
  hubctl import z2m DIR|FILE... [--url URL --token T] [--out FILE] [options]
  hubctl import zha ZIGBEE_DB [--backup FILE] [--ha-storage DIR] [--url …] [options]
  hubctl import doc FILE [--url …] [options]
                            migrate from Zigbee2MQTT (its data directory or
                            database.db, coordinator_backup.json,
                            configuration.yaml/devices.yaml) or ZHA (zigbee.db,
                            the newest network backup in it or --backup, names
                            and areas from Home Assistant's .storage) without
                            pairing again (docs/migration.md): the import
                            document to stdout or --out; with --url the hub's
                            preview, with --apply the import; options --force
                            (replace the running network), --confirm (re-tag
                            another network's records), --confirm-ieee-write-once
                            (EZSP), --confirm-fewer-keys (the radio cannot
                            keep every link key), --keep-ieee, --skip-backup,
                            --remove-missing,
                            --reconfigure auto|always|never, --json
";

/// `serve`'s MQTT bridge settings: `--mqtt-settings FILE` (else RAM), with
/// the command-line overrides applied and stored.
fn mqtt_settings(args: &mut Args) -> Result<Arc<dyn hub_mqtt::SettingsStore>, String> {
    let store: Arc<dyn hub_mqtt::SettingsStore> = match args.value("--mqtt-settings") {
        Some(p) => Arc::new(hub_mqtt::FileStore(p.into())),
        None => Arc::new(hub_mqtt::MemoryStore::default()),
    };
    let mut o = serde_json::Map::new();
    if let Some(hp) = args.value("--mqtt") {
        let (host, port) = match hp.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), p.parse::<u16>().map_err(|_| format!("--mqtt {hp}: bad port"))?),
            None => (hp.clone(), 1883),
        };
        o.insert("enabled".into(), true.into());
        o.insert("host".into(), host.into());
        o.insert("port".into(), port.into());
    }
    if let Some(b) = args.value("--mqtt-base") {
        o.insert("base_topic".into(), b.into());
    }
    if args.flag("--mqtt-discovery") {
        o.insert("discovery".into(), true.into());
    }
    if let Some(u) = args.value("--mqtt-user") {
        o.insert("username".into(), u.into());
    }
    if let Some(p) = args.value("--mqtt-password") {
        o.insert("password".into(), p.into());
    }
    if !o.is_empty() {
        let mut c = hub_mqtt::MqttConfig::from_store(store.load().as_deref());
        c.apply(&o, true).map_err(|e| format!("--mqtt…: {e}"))?;
        store.save(&c.to_store())?;
    }
    Ok(store)
}

/// `serve`'s catalog store: the hubdata image.
fn catalog_setup(args: &mut Args) -> Result<hub_app::CatalogSetup, String> {
    use hub_app::catalog::data::{DataFlash, MemData};
    const HUBDATA: u32 = 1 << 20;
    let flash: Box<dyn DataFlash> = match args.value("--hubdata") {
        Some(p) => Box::new(MemData::file(std::path::Path::new(&p), HUBDATA).map_err(|e| format!("{p}: {e}"))?),
        None => Box::new(MemData::new(HUBDATA)),
    };
    
    let extra_keys = match args.value("--catalog-key") {
        Some(h) => {
            let b = unhex(&h).filter(|b| b.len() == 32).ok_or("--catalog-key: 64 hex digits")?;
            vec![b.try_into().unwrap()]
        }
        None => vec![],
    };
    let fetch = args
        .flag("--catalog-fetch")
        .then(|| hub_host::https::Https::setup(concat!("hubctl/", env!("CARGO_PKG_VERSION"))));
    Ok(hub_app::CatalogSetup {
        extra_keys,
        fetch,
        ..hub_app::CatalogSetup::new(std::sync::Arc::new(std::sync::Mutex::new(flash)))
    })
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    (0..s.len() / 2).map(|i| u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok()).collect()
}

struct Logger(Instant, log::LevelFilter);

impl log::Log for Logger {
    fn enabled(&self, m: &log::Metadata<'_>) -> bool {
        m.level() <= self.1
    }
    fn log(&self, r: &log::Record<'_>) {
        if self.enabled(r.metadata()) {
            let t = self.0.elapsed().as_secs_f64();
            eprintln!("{t:>8.3} {:5} {}", r.level(), r.args());
            if r.level() <= log::Level::Info {
                platform::LOGS.push(&format!("{t:.3} {} {}", r.level(), r.args()));
            }
        }
    }
    fn flush(&self) {}
}

fn urandom() -> Rng {
    Arc::new(|buf: &mut [u8]| {
        let mut f = std::fs::File::open("/dev/urandom").expect("/dev/urandom");
        f.read_exact(buf).expect("/dev/urandom");
    })
}

struct Args(Vec<String>);

impl Args {
    fn flag(&mut self, name: &str) -> bool {
        match self.0.iter().position(|a| a == name) {
            Some(i) => {
                self.0.remove(i);
                true
            }
            None => false,
        }
    }
    fn value(&mut self, name: &str) -> Option<String> {
        let i = self.0.iter().position(|a| a == name)?;
        self.0.remove(i);
        (i < self.0.len()).then(|| self.0.remove(i))
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect()
}

fn parse_u32(s: &str) -> Option<u32> {
    match s.strip_prefix("0x") {
        Some(h) => u32::from_str_radix(h, 16).ok(),
        None => s.parse().ok(),
    }
}

fn print_status(s: &HubStatus) {
    println!("session: {:?}", s.session);
    if let Some(n) = &s.ncp {
        let g = &n.negotiated;
        println!(
            "ncp: fw {:?} v{}.{} chip {} caps 0x{:X} epoch {} cookie 0x{:08X} line {} {}",
            g.fw,
            g.major,
            g.minor,
            g.chip,
            g.ncp_caps,
            n.link.epoch,
            n.link.peer_cookie,
            n.line.baud,
            if n.line.flow { "rts/cts" } else { "no flow" }
        );
        println!("  capacities {:?}", g.capacities);
        if let Some(i) = &n.info {
            println!(
                "  ieee {} flash {} KiB transport {} uart {} flow {} board {:?} product {:?}",
                hex(&i.ieee_active),
                i.flash_size / 1024,
                i.transport,
                i.uart_baud,
                i.uart_flow,
                i.board,
                i.product
            );
        }
        if let Some(r) = &n.ready {
            println!(
                "  ready: reset_reason {} network_state {} table_epoch 0x{:08X} fc limits {}/{}",
                r.reset_reason, r.network_state, r.table_epoch, r.nwk_fc_limit, r.aps_fc_limit
            );
        }
    }
    if let Some(n) = &s.network {
        println!(
            "network: state {} PAN 0x{:04X} EPID {} channel {} short 0x{:04X} update {} key_seq {}",
            n.state,
            n.pan_id,
            hex(&n.ext_pan_id),
            n.channel,
            n.short,
            n.nwk_update_id,
            n.key_seq
        );
    }
    println!("ownership: {:?}", s.ownership);
    for slot in &s.slots {
        println!(
            "slot {}: state {} version 0x{:08X} sha256 {}…",
            slot.slot,
            slot.state,
            slot.version,
            hex(&slot.sha256[..6])
        );
    }
    if let Some(c) = &s.counters {
        println!(
            "frame counters: nwk {}/{} aps {}/{} stride {}",
            c.nwk_current, c.nwk_limit, c.aps_current, c.aps_limit, c.stride
        );
    }
    println!(
        "resumes {} (last {:?}), NCP restarts {}, fw {:?}, devices {}, store {} ({:?})",
        s.resumes,
        s.last_resume,
        s.ncp_restarts,
        s.fw,
        s.devices,
        if s.store_volatile {
            "volatile"
        } else {
            "persistent"
        },
        s.journal
    );
    if let Some(e) = &s.last_error {
        println!("last error: {e}");
    }
}

fn print_event(m: &Message) {
    println!("event 0x{:04X} seq {} {}", m.msg_id, m.tid, hex(&m.payload));
}

/// SYS_ECHO's payload limit (ZRHP; the zigbee-rs NCP answers
/// INVALID_PARAMETER above it).
const MAX_ECHO: usize = 64;
/// What an echo's response takes of the NCP's response budget besides its
/// payload: the message header and the status.
const ECHO_RESPONSE_OVERHEAD: usize = hub_ncp::zrhp::msg::HEADER_LEN + 1;

/// `echo`'s and `soak`'s load: bytes per echo and echoes in flight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct EchoLoad {
    size: usize,
    depth: usize,
}

impl EchoLoad {
    /// `--echo-size` and `--echo-depth`; `budget`: the NCP's response
    /// budget (capacity `host_response_bytes`), when it reports one: the
    /// echoes in flight must fit, else it answers BUSY.
    fn parse(args: &mut Args, budget: Option<u32>) -> Result<EchoLoad, String> {
        let size = match args.value("--echo-size") {
            None => 32,
            Some(v) => v.parse().ok().filter(|n| (1..=MAX_ECHO).contains(n)).ok_or_else(|| {
                format!(
                    "--echo-size {v}: 1 to {MAX_ECHO} bytes (SYS_ECHO's limit; the zigbee-rs NCP answers INVALID_PARAMETER above it); \
                     for larger frames keep echoes in flight: --echo-depth N batches N of them into one frame"
                )
            })?,
        };
        let depth = match args.value("--echo-depth") {
            None => 1,
            Some(v) => v
                .parse()
                .ok()
                .filter(|n| (1..=64).contains(n))
                .ok_or_else(|| format!("--echo-depth {v}: 1 to 64"))?,
        };
        let need = depth * (size + ECHO_RESPONSE_OVERHEAD);
        match budget {
            Some(b) if need > b as usize => Err(format!(
                "--echo-depth {depth} x (--echo-size {size} + {ECHO_RESPONSE_OVERHEAD}) = {need} B: over the NCP's response budget \
                 (host_response_bytes {b} B), it would answer BUSY"
            )),
            _ => Ok(EchoLoad { size, depth }),
        }
    }
}

impl std::fmt::Display for EchoLoad {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} B echoes, {} in flight", self.size, self.depth)
    }
}

/// The NCP's response budget (capacity `host_response_bytes`), if reported.
fn response_budget(hub: &Hub) -> Option<u32> {
    hub.status()
        .ncp?
        .negotiated
        .capacity(capacity::HOST_RESPONSE_BYTES)
}

/// One SYS_ECHO of `size` bytes (a pattern of round `i`), checked.
fn echo_round(hub: &Hub, i: u32, size: usize) -> Result<Duration, hub_ncp::driver::Error> {
    let data: Vec<u8> = (0..size)
        .map(|k| (i as usize).wrapping_add(k * 7) as u8)
        .collect();
    let t = Instant::now();
    let rsp = hub
        .client()
        .call(&SysEcho { data: Rest(&data) }, CallOpts::default())?;
    if rsp.payload.get(1..) != Some(&data[..]) {
        return Err(hub_ncp::driver::Error::Other("echo mismatch".into()));
    }
    Ok(t.elapsed())
}

/// Echoes of `load`, `load.depth` at once, while `more(round)`; with
/// `stop_on_error` no new round starts after one failed. Every round's
/// result, in the order they ended.
fn echo_rounds(
    hub: &Hub,
    load: EchoLoad,
    stop_on_error: bool,
    more: impl Fn(u32) -> bool + Sync,
) -> Vec<Result<Duration, hub_ncp::driver::Error>> {
    let next = AtomicU32::new(0);
    let failed = AtomicBool::new(false);
    let results = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for _ in 0..load.depth {
            s.spawn(|| {
                loop {
                    if stop_on_error && failed.load(Ordering::Relaxed) {
                        break;
                    }
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if !more(i) {
                        break;
                    }
                    let r = echo_round(hub, i, load.size);
                    if r.is_err() {
                        failed.store(true, Ordering::Relaxed);
                    }
                    results.lock().unwrap().push(r);
                }
            });
        }
    });
    results.into_inner().unwrap()
}

/// `(median, worst)` of `times`.
fn median_worst(times: &mut [Duration]) -> (Duration, Duration) {
    times.sort_unstable();
    let median = times.get(times.len() / 2).copied().unwrap_or_default();
    (median, times.last().copied().unwrap_or_default())
}

/// Frames the ZRHP host core wrote (every `PortTx::write_all`): how many,
/// the largest, and those longer than one 64-byte USB packet.
static TX_WRITES: AtomicU64 = AtomicU64::new(0);
static TX_LARGEST: AtomicUsize = AtomicUsize::new(0);
static TX_OVER_64: AtomicU64 = AtomicU64::new(0);
/// The serial radio's bytes per write (0: whole frames).
static WRITE_CHUNK: AtomicUsize = AtomicUsize::new(0);

/// A transmit half that counts what it writes ([`TX_WRITES`]).
struct CountingTx<T>(T);

impl<T: PortTx> PortTx for CountingTx<T> {
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        TX_WRITES.fetch_add(1, Ordering::Relaxed);
        TX_LARGEST.fetch_max(data.len(), Ordering::Relaxed);
        if data.len() > 64 {
            TX_OVER_64.fetch_add(1, Ordering::Relaxed);
        }
        self.0.write_all(data)
    }
    fn set_line(&mut self, line: Line) -> io::Result<()> {
        self.0.set_line(line)
    }
    fn line_rate(&self, line: Line) -> u32 {
        self.0.line_rate(line)
    }
}

/// What the host wrote since `before` (`TX_WRITES`, `TX_OVER_64`).
fn tx_summary(before: (u64, u64)) -> String {
    let chunk = match WRITE_CHUNK.load(Ordering::Relaxed) {
        0 => "whole-frame writes".to_string(),
        n => format!("write chunk {n} B"),
    };
    format!(
        "{} frames, largest {} B, {} over 64 B ({chunk})",
        TX_WRITES.load(Ordering::Relaxed) - before.0,
        TX_LARGEST.load(Ordering::Relaxed),
        TX_OVER_64.load(Ordering::Relaxed) - before.1
    )
}

fn tx_snapshot() -> (u64, u64) {
    (
        TX_WRITES.load(Ordering::Relaxed),
        TX_OVER_64.load(Ordering::Relaxed),
    )
}

/// The NCP's link counters that tell of a damaged link (ZRHP 5.12).
const NCP_LINK_COUNTERS: [(u16, &str); 6] = [
    (0x0113, "rx_bad_frame"),
    (0x0109, "naks_sent"),
    (0x0119, "rx_overflow"),
    (0x0114, "rx_duplicate"),
    (0x0103, "tx_retransmissions"),
    (0x0702, "busy_responses"),
];

/// The NCP's link and queue counters (`DIAG_GET_COUNTERS`), if it answers.
fn ncp_counters(hub: &Hub) -> Option<Vec<(u16, u32)>> {
    hub.diag_counters(0x01 | 0x40).ok()
}

/// What changed in [`NCP_LINK_COUNTERS`] since `before`.
fn ncp_counters_delta(hub: &Hub, before: Option<&[(u16, u32)]>) -> String {
    let (Some(before), Some(after)) = (before, ncp_counters(hub)) else {
        return "unavailable".into();
    };
    let get = |l: &[(u16, u32)], id| l.iter().find(|(i, _)| *i == id).map(|(_, v)| *v);
    let changed: Vec<String> = NCP_LINK_COUNTERS
        .iter()
        .filter_map(|&(id, name)| {
            let (a, b) = (get(&after, id)?, get(before, id).unwrap_or(0));
            // Counted again from 0 after an NCP restart.
            Some(format!("{name} +{}", if a >= b { a - b } else { a }))
        })
        .collect();
    if changed.is_empty() {
        "no link counters reported".into()
    } else {
        changed.join(", ")
    }
}

static HOLD_TRIAL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static OTA_STORE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
/// `--sim-crash`: hub/system reports a crashed previous boot.
/// The remote radio's link (`--tcp`).
static REMOTE: std::sync::OnceLock<hub_link::TcpLink> = std::sync::OnceLock::new();
static SIM_CRASH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// `serve`'s OTA area: `--ota-store FILE`, or RAM (512 KiB).
fn ota_area() -> hub_app::OtaFlash {
    const SECTORS: u32 = 128;
    let flash: Box<dyn hub_ncp::store::Flash> = match OTA_STORE.get().cloned().flatten() {
        Some(p) => match FileFlash::open(p.as_ref(), SECTORS, SECTOR) {
            Ok(f) => Box::new(f),
            Err(e) => {
                log::warn!("{p}: {e}; OTA images in RAM");
                Box::new(hub_ncp::store::MemFlash::new(SECTORS, SECTOR))
            }
        },
        None => Box::new(hub_ncp::store::MemFlash::new(SECTORS, SECTOR)),
    };
    hub_app::OtaFlash::new(flash)
}

fn run(hub: &Hub, mut args: Args) -> Result<(), String> {
    let cmd = if args.0.is_empty() {
        "status".to_string()
    } else {
        args.0.remove(0)
    };
    let ready = hub.wait_ready(Duration::from_secs(20));
    if !ready && cmd != "status" {
        return Err(format!("no session: {:?}", hub.status().session));
    }
    match cmd.as_str() {
        "status" => {
            if ready {
                let _ = hub.fw_slots();
            }
            print_status(&hub.status());
            // Whose the hub's device registry and other network records are.
            println!("registry: {:?}", hub.registry());
            if !ready {
                return Err("no session".into());
            }
        }
        "echo" => {
            let load = EchoLoad::parse(&mut args, response_budget(hub))?;
            let n = args.0.first().and_then(|s| s.parse().ok()).unwrap_or(10u32);
            hub.client().take_latency();
            let tx = tx_snapshot();
            let t = Instant::now();
            let results = echo_rounds(hub, load, true, |i| i < n);
            let elapsed = t.elapsed();
            let mut times = Vec::with_capacity(results.len());
            for r in results {
                times.push(r.map_err(|e| e.to_string())?);
            }
            let total: Duration = times.iter().sum();
            let rounds = times.len() as u32;
            let (median, worst) = median_worst(&mut times);
            println!(
                "echo x{rounds} ({load}) in {elapsed:?}: mean {:?} median {median:?} worst {worst:?}; {}",
                total / rounds.max(1),
                hub.client().take_latency()
            );
            println!("host writes: {}", tx_summary(tx));
        }
        "soak" => {
            let load = EchoLoad::parse(&mut args, response_budget(hub))?;
            let secs: u64 = args.0.first().and_then(|s| s.parse().ok()).unwrap_or(30);
            let ncp_before = ncp_counters(hub);
            let host_before = hub.client().counters();
            let tx = tx_snapshot();
            let until = Instant::now() + Duration::from_secs(secs);
            let results = echo_rounds(hub, load, false, |_| Instant::now() < until);
            let (mut failed, mut interrupted) = (0u64, 0u64);
            let mut times = Vec::with_capacity(results.len());
            for r in &results {
                match r {
                    Ok(d) => times.push(*d),
                    // In flight when the NCP rebooted: expected, not a failure.
                    Err(hub_ncp::driver::Error::LinkReset) => interrupted += 1,
                    Err(e) => {
                        failed += 1;
                        log::warn!("echo: {e}");
                    }
                }
            }
            let (median, worst) = median_worst(&mut times);
            let s = hub.status();
            let c = hub.client().counters();
            println!(
                "soak {secs} s ({load}): {} rounds, {} ok, {failed} failed, {interrupted} interrupted by NCP resets",
                results.len(),
                times.len()
            );
            println!("  latency: median {median:?} worst {worst:?}");
            println!("  host writes: {}", tx_summary(tx));
            println!(
                "  host link: tx {} retx {} rto {} naks received {}; rx {} bad {} dup {}",
                c.tx_frames.wrapping_sub(host_before.tx_frames),
                c.tx_retransmissions
                    .wrapping_sub(host_before.tx_retransmissions),
                c.tx_rto_expiries.wrapping_sub(host_before.tx_rto_expiries),
                c.naks_received.wrapping_sub(host_before.naks_received),
                c.rx_frames.wrapping_sub(host_before.rx_frames),
                c.rx_bad_frame.wrapping_sub(host_before.rx_bad_frame),
                c.rx_duplicate.wrapping_sub(host_before.rx_duplicate)
            );
            println!(
                "  NCP link: {}",
                ncp_counters_delta(hub, ncp_before.as_deref())
            );
            println!("  resumes {} NCP restarts {}", s.resumes, s.ncp_restarts);
            if failed > 0 {
                return Err("echo failures".into());
            }
        }
        "form" => {
            let mut req = FormRequest::default();
            if let Some(ch) = args.value("--channel").and_then(|c| c.parse::<u32>().ok()) {
                req.channel_mask = 1 << ch;
            }
            let n = hub.form(req).map_err(|e| e.to_string())?;
            println!(
                "formed PAN 0x{:04X} EPID {} channel {}",
                n.pan_id,
                hex(&n.ext_pan_id),
                n.channel
            );
        }
        "permit" => {
            let secs = args.0.first().and_then(|s| s.parse().ok()).unwrap_or(60u8);
            hub.permit_join(secs).map_err(|e| e.to_string())?;
            println!("joining open for {secs} s");
        }
        "listen" => {
            let secs: u64 = args.0.first().and_then(|s| s.parse().ok()).unwrap_or(30);
            let events = hub.subscribe();
            let until = Instant::now() + Duration::from_secs(secs);
            while let Some(left) = until.checked_duration_since(Instant::now()) {
                if let Ok(m) = events.recv_timeout(left) {
                    print_event(&m);
                }
            }
        }
        "fw-slots" => {
            for s in hub.fw_slots().map_err(|e| e.to_string())? {
                println!(
                    "slot {}: state {} version 0x{:08X} sha256 {}",
                    s.slot,
                    s.state,
                    s.version,
                    hex(&s.sha256)
                );
            }
        }
        "fw-update" => {
            let path = PathBuf::from(args.0.first().ok_or("fw-update FILE")?);
            let version = args
                .value("--version")
                .and_then(|v| parse_u32(&v))
                .ok_or("--version 0xMMmmrrrr")?;
            let mut src = FileSource::open(&path).map_err(|e| e.to_string())?;
            let (size, sha256) = src.measure().map_err(|e| e.to_string())?;
            let image = FwImage {
                size,
                sha256,
                version,
                format: 1,
                flags: 0,
            };
            let t = Instant::now();
            let slot = hub.fw_update(&image, &mut src).map_err(|e| e.to_string())?;
            println!(
                "staged {size} B in slot {slot} in {:?}; trial boot",
                t.elapsed()
            );
            if HOLD_TRIAL.load(std::sync::atomic::Ordering::Relaxed) {
                let trial = hub.wait_status(Duration::from_secs(120), |s| {
                    s.slots.iter().any(|x| {
                        x.slot == slot && x.state == hub_ncp::fw::slot_state::RUNNING_TRIAL
                    })
                });
                println!("trial image running in slot {slot}, not confirmed: {trial}");
                for x in hub.status().slots {
                    println!(
                        "slot {}: state {} version 0x{:08X}",
                        x.slot, x.state, x.version
                    );
                }
                return Ok(());
            }
            let done = hub.wait_status(Duration::from_secs(120), |s| {
                !matches!(
                    s.fw,
                    hub_ncp::FwState::Activated { .. }
                        | hub_ncp::FwState::Staging { .. }
                        | hub_ncp::FwState::Verifying { .. }
                )
            });
            println!(
                "result: {:?}{}",
                hub.status().fw,
                if done { "" } else { " (timeout)" }
            );
        }
        "fw-confirm" => {
            hub.fw_confirm().map_err(|e| e.to_string())?;
            println!("confirmed");
        }
        "reset" => {
            let hard = args.flag("--hard");
            if hard && REMOTE.get().is_some() {
                return Err("no reset line to a remote radio: `reset` resets it in software (SYS_RESET)".into());
            }
            let before = hub.status().resumes;
            hub.reset_ncp(hard).map_err(|e| e.to_string())?;
            let resumed = hub.wait_status(Duration::from_secs(20), |s| s.resumes > before);
            println!(
                "NCP reset ({}); resumed: {resumed}",
                if hard { "EN" } else { "SYS_RESET" }
            );
            let _ = hub
                .client()
                .call_empty(ids::SYS_GET_STATUS, CallOpts::default());
        }
        "serve" => {
            let backend = hub_app::Backend::zrhp(hub.clone());
            let backend = match REMOTE.get() {
                Some(l) => backend.remote(l.clone()),
                None => backend,
            };
            serve_app(&mut args, backend)?
        }
        other => return Err(format!("unknown command {other:?}\n{USAGE}")),
    }
    Ok(())
}

/// `serve`: the hub application on `backend` with its WebSocket API, the
/// web UI and the MQTT bridge.
fn serve_app(args: &mut Args, backend: hub_app::Backend) -> Result<(), String> {
    let addr = args
        .value("--listen")
        .unwrap_or_else(|| "127.0.0.1:8099".into());
    let token = args
        .value("--token")
        .or_else(|| std::env::var("HUB_TOKEN").ok())
        .unwrap_or_else(|| {
            let mut b = [0u8; 12];
            urandom()(&mut b);
            hex(&b).to_lowercase()
        });
    let until = args
        .value("--for")
        .and_then(|s| s.parse().ok())
        .map(|s: u64| Instant::now() + Duration::from_secs(s));
    let wifi_channel = args.value("--wifi-channel").and_then(|c| c.parse().ok());
    let desktop = platform::Desktop {
        started: Instant::now(),
        rng: urandom(),
        wifi_channel,
        wifi: Default::default(),
        crashed: SIM_CRASH.load(std::sync::atomic::Ordering::Relaxed),
    };
    let cfg = hub_app::AppConfig {
        hub_name: "hubctl".into(),
        api_token: token.clone(),
        platform: Some(Arc::new(desktop)),
        ..Default::default()
    };
    let catalog = catalog_setup(args)?;
    let mqtt_store = mqtt_settings(args)?;
    let zrhp = backend.kind == hub_coord::BackendKind::Zrhp;
    // NCP releases downloaded by `ncp/update/online` (always: a desktop
    // has TLS).
    let ncp_fetch = hub_host::https::Https::setup(concat!("hubctl/", env!("CARGO_PKG_VERSION")));
    let app = hub_app::App::start_backend(backend, hub_app::AppConfig { ota_flash: ota_area(), ..cfg }, Some(catalog));
    // A zigbee-rs NCP is updated over its own link (`FW_*`): the web UI's
    // Settings › Zigbee radio firmware, `ncp/update/*`.
    if zrhp {
        app.add_hook(Box::new(hub_app::ncpfw::Hook::new(&app, None, Some(ncp_fetch), None)));
    }
    let transport: hub_mqtt::TransportFactory =
        Arc::new(|| Box::new(hub_mqtt::tcp::TcpTransport::new()) as Box<dyn hub_mqtt::Transport>);
    let mqtt = hub_mqtt::MqttService::start(&app, mqtt_store, transport, hub_mqtt::ServiceConfig::default());
    if let Some(h) = simdev::SimHook::new() {
        app.add_hook(Box::new(h));
    }
    println!("token: {token}");
    let result = serve::serve(&app, &addr, until).map_err(|e| format!("{addr}: {e}"));
    mqtt.stop();
    let st = app.status();
    app.shutdown();
    println!(
        "app: {} devices ({} restored, {} imported from the NCP), registry writes {} errors {}, APS accepted {} busy {} failed {}",
        st.devices,
        st.restored,
        st.imported,
        st.registry_writes,
        st.registry_errors,
        st.aps.accepted,
        st.aps.busy,
        st.aps.failed
    );
    result
}

/// The remote radio of `--tcp` (`HOST[:PORT]` or `tcp://…`), its link
/// started.
fn tcp_link(arg: &str) -> Result<hub_link::TcpLink, String> {
    let url = if arg.contains("://") { arg.to_string() } else { format!("tcp://{arg}") };
    let radio = hub_link::Radio::parse(&url)?;
    let addr = radio.tcp().ok_or("--tcp: a host and a port")?.clone();
    let link = hub_link::TcpLink::start(hub_link::TcpConfig::new(addr)).map_err(|e| e.to_string())?;
    log::info!("remote radio {}", link.url());
    Ok(link)
}

/// `--backend ezsp`: the hub application on the EZSP backend and its
/// simulated EmberZNet NCP (EZSP 13, EmberZNet 7.4.5 as on the SONOFF
/// Dongle Max), which runs a network already, or a remote EmberZNet NCP
/// (`--tcp`). Only `serve`.
fn run_ezsp(store: Store, sim: bool, sim_devices: bool, mut args: Args) -> Result<(), String> {
    use hub_ezsp::sim::{Faults, Sim, SimConfig};
    let tcp = args.value("--tcp");
    let baud = args.value("--baud").and_then(|b| b.parse::<u32>().ok());
    if !sim && tcp.is_none() {
        return Err("--backend ezsp needs --sim or --tcp: a serial EmberZNet NCP is not supported by hubctl yet".into());
    }
    if args.0.first().map(String::as_str) != Some("serve") {
        return Err(format!("--backend ezsp: only the serve command\n{USAGE}"));
    }
    args.0.remove(0);
    if let Some(t) = tcp {
        let link = tcp_link(&t)?;
        let report = std::sync::Arc::new(std::sync::Mutex::new(hub_ezsp::coord::LinkReport::default()));
        hub_link::ezsp::attach(&link, &report);
        let opts = hub_ezsp::coord::EzspOptions {
            baud: baud.unwrap_or(0),
            link: Some(report),
            remote: Some(std::sync::Arc::new(link.clone())),
            ..Default::default()
        };
        let backend = hub_app::Backend::ezsp(link.port(), hub_ezsp::SystemClock::default(), opts, store);
        return serve_app(&mut args, backend.remote(link));
    }
    let cfg = SimConfig {
        ezsp_version: 13,
        stack_version: hub_ezsp::ezsp::StackVersion(0x7450),
        version_info: [0, 0, 7, 4, 5, 0, 0xAA],
        ..SimConfig::default()
    };
    // The simulated NCP runs the hub's network (a real radio's network the
    // records do not own stays down: docs/ezsp-backend.md "Stored networks").
    let mut store = store;
    let n = &cfg.network;
    let own = hub_coord::NetworkIdentity {
        ext_pan_id: n.extended_pan_id,
        key_id: None,
        pan_id: n.pan_id,
        channel: n.radio_channel,
        key_seq: 0,
        coordinator_ieee: cfg.effective_eui64().0,
    };
    hub_app::NcpNvRecords::own_simulated(&mut store, hub_coord::BackendKind::Ezsp, own).map_err(|e| format!("store: {e}"))?;
    let (sim, transport, clock) = Sim::new(cfg, Faults::none());
    // Virtual time follows real time (the app's ticks and timeouts are real).
    sim.set_pace(Some(1));
    if sim_devices {
        simdev::start_ezsp(&sim);
    }
    let backend = hub_app::Backend::ezsp(transport, clock, hub_ezsp::coord::EzspOptions::default(), store);
    serve_app(&mut args, backend)
}

/// A TI Z-Stack coordinator on a serial port (`--backend znp --serial`).
struct ZnpSerial {
    port: Box<dyn serialport::SerialPort>,
    /// `--no-reset`: the RTS/DTR lines are left alone.
    reset: bool,
    /// `--znp-trace`: every byte written and read, logged.
    trace: bool,
    /// Bytes per write (0: whole frames).
    write_chunk: usize,
}

impl hub_znp::Transport for ZnpSerial {
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        use std::io::Write;
        if self.trace {
            log::info!("mt> {}", hex(data));
        }
        hub_host::serial::write_chunked(&mut self.port, data, self.write_chunk)?;
        self.port.flush()
    }

    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        self.port.set_timeout(timeout.max(Duration::from_millis(1)))?;
        match self.port.read(buf) {
            Err(e) if e.kind() == io::ErrorKind::TimedOut => Ok(0),
            Ok(n) if self.trace && n > 0 => {
                log::info!("mt< {}", hex(&buf[..n]));
                Ok(n)
            }
            r => r,
        }
    }

    /// RTS pulses RESET; DTR (the ROM bootloader's backdoor pin) stays
    /// released so the application starts (zigpy-znp's and
    /// zigbee-herdsman's sequence, 150 ms steps).
    fn reset_radio(&mut self) -> io::Result<bool> {
        if !self.reset {
            return Ok(false);
        }
        let map = |e: serialport::Error| io::Error::other(e.to_string());
        for rts in [false, true, false] {
            self.port.write_data_terminal_ready(false).map_err(map)?;
            self.port.write_request_to_send(rts).map_err(map)?;
            std::thread::sleep(Duration::from_millis(150));
        }
        Ok(true)
    }
}

/// `probe`: what the radio on `--serial` or `--tcp` runs, as JSON on
/// stdout (`hub_host::probe`: the Linux daemon's `auto` and `--probe`);
/// whether anything answered.
fn probe(serial: Option<String>, tcp: Option<String>, baud: Option<u32>, reset: bool) -> Result<bool, String> {
    use hub_host::probe::{Port, PortProber};
    use hub_host::serial::{Flow, SerialLink};
    let rng = urandom();
    let cookie = move || {
        let mut b = [0u8; 4];
        while u32::from_le_bytes(b) == 0 {
            rng(&mut b);
        }
        u32::from_le_bytes(b)
    };
    let v = match (serial, tcp) {
        (Some(path), None) => {
            let baud = baud.unwrap_or(115_200);
            let link = SerialLink::open(&path, baud, Flow::None, false).map_err(|e| e.to_string())?;
            let mut prober = PortProber {
                port: Port::Serial(&link),
                zrhp_line: Line { baud, flow: false },
                reset,
                cookie: Box::new(cookie),
                reset_at: None,
            };
            let (_, v) = hub_host::probe::report(&path, &mut prober);
            link.stop();
            v
        }
        (None, Some(t)) => {
            if reset {
                return Err("probe --reset: no reset line to a remote radio".into());
            }
            let link = tcp_link(&t)?;
            if !link.wait_connected(Duration::from_secs(10)) {
                log::warn!("{} does not answer yet", link.url());
            }
            let url = link.url().to_string();
            let mut prober = PortProber {
                port: Port::Tcp(&link),
                zrhp_line: Line { baud: baud.unwrap_or(0), flow: false },
                reset: false,
                cookie: Box::new(cookie),
                reset_at: None,
            };
            let (_, v) = hub_host::probe::report(&url, &mut prober);
            link.shutdown();
            v
        }
        _ => return Err(format!("probe: --serial PATH or --tcp HOST[:PORT]\n{USAGE}")),
    };
    println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
    Ok(!v["backend"].is_null())
}

/// `--backend znp`: the hub application on the ZNP backend, on a Z-Stack
/// 3.x.0 coordinator at `serial`, behind a TCP bridge (`--tcp`) or on its
/// simulated NCP (a network formed already). Only `serve`.
fn run_znp(
    store: Store,
    sim: bool,
    sim_devices: bool,
    serial: Option<String>,
    write_chunk: WriteChunk,
    mut args: Args,
) -> Result<(), String> {
    let tcp = args.value("--tcp");
    let remote_baud = args.0.iter().any(|a| a == "--baud");
    let baud = args.value("--baud").and_then(|b| b.parse().ok()).unwrap_or(115_200u32);
    let reset = !args.flag("--no-reset");
    let trace = args.flag("--znp-trace");
    if args.0.first().map(String::as_str) != Some("serve") {
        return Err(format!("--backend znp: only the serve command\n{USAGE}"));
    }
    args.0.remove(0);
    let backend = if sim {
        let (sim, transport, clock) = hub_znp::sim::Sim::new(hub_znp::sim::SimConfig::default());
        // Virtual time follows real time (the app's ticks and timeouts are real).
        sim.set_pace(Some(1));
        if sim_devices {
            simdev::start_znp(&sim);
        }
        hub_app::Backend::znp(transport, clock, hub_znp::coord::ZnpOptions::default(), store)
    } else if let Some(path) = serial {
        if sim_devices {
            return Err("--sim-devices: with --sim only".into());
        }
        let mut port = serialport::new(&path, baud)
            .timeout(Duration::from_millis(50))
            .open()
            .map_err(|e| format!("{path}: {e}"))?;
        // Released at once: an asserted DTR at a reset enters the ROM bootloader.
        let _ = port.write_data_terminal_ready(false);
        let _ = port.write_request_to_send(false);
        let chunking = write_chunk.resolve(&path);
        log::info!("{path}: {baud} Bd, {chunking}");
        let opts = hub_znp::coord::ZnpOptions { baud, ..Default::default() };
        let port = ZnpSerial {
            port,
            reset,
            trace,
            write_chunk: chunking.bytes,
        };
        hub_app::Backend::znp(port, hub_znp::SystemClock::default(), opts, store)
    } else if let Some(t) = tcp {
        if sim_devices {
            return Err("--sim-devices: with --sim only".into());
        }
        // No reset line: the watchdog's reset is SYS_RESET_REQ; the NCP is
        // checked after each new connection (docs/remote-radio.md).
        let link = tcp_link(&t)?;
        let report = Arc::new(std::sync::Mutex::new(hub_znp::coord::LinkReport::default()));
        hub_link::znp::attach(&link, &report);
        let opts = hub_znp::coord::ZnpOptions {
            baud: if remote_baud { baud } else { 0 },
            link: Some(report),
            remote: Some(Arc::new(link.clone())),
            ..Default::default()
        };
        let backend = hub_app::Backend::znp(link.port(), hub_znp::SystemClock::default(), opts, store);
        backend.remote(link)
    } else {
        return Err(format!("--backend znp needs --serial PATH, --tcp HOST[:PORT] or --sim\n{USAGE}"));
    };
    serve_app(&mut args, backend)
}

fn main() -> ExitCode {
    let mut args = Args(std::env::args().skip(1).collect());
    if args.flag("-h") || args.flag("--help") {
        print!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let level = if args.flag("-vv") {
        log::LevelFilter::Trace
    } else if args.flag("-v") {
        log::LevelFilter::Debug
    } else {
        log::LevelFilter::Info
    };
    let _ = log::set_logger(Box::leak(Box::new(Logger(Instant::now(), level))));
    log::set_max_level(level);

    if args.0.first().map(String::as_str) == Some("mqtt-broker") {
        let addr = args.value("--listen").unwrap_or_else(|| "127.0.0.1:1883".into());
        let auth = args.value("--user").map(|u| (u, args.value("--password").unwrap_or_default()));
        return match hub_mqtt::broker::Broker::start(&addr, auth) {
            Ok(b) => {
                println!("mqtt-broker: listening on {}", b.addr());
                let mut seen = 0;
                loop {
                    std::thread::sleep(Duration::from_millis(200));
                    let log = b.published();
                    for (t, p, r) in &log[seen..] {
                        log::debug!("{}{t} {}", if *r { "(retained) " } else { "" }, String::from_utf8_lossy(p));
                    }
                    seen = log.len();
                }
            }
            Err(e) => {
                eprintln!("error: {addr}: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.0.first().map(String::as_str) == Some("catalog-verify") {
        let mut ok = true;
        for (slot, kid) in hub_app::catalog::key_ids() {
            println!("trusted key slot {slot}: kid {}", hex(&kid).to_lowercase());
        }
        for path in &args.0[1..] {
            let bytes = match std::fs::read(path) {
                Ok(b) => b,
                Err(e) => {
                    eprintln!("{path}: {e}");
                    ok = false;
                    continue;
                }
            };
            let result = if bytes.starts_with(b"ZDB1") {
                hub_app::catalog::verify_bank(&bytes)
                    .map(|_| "bank: body hash and signature ok".to_string())
                    .map_err(|e| format!("{e:?}"))
            } else {
                hub_app::catalog::verify_manifest(&bytes)
                    .map(|m| {
                        format!(
                            "manifest {}.{}: {} banks, signature ok",
                            m.catalog_date,
                            m.catalog_serial,
                            m.banks.len()
                        )
                    })
                    .map_err(|e| format!("{e:?}"))
            };
            match result {
                Ok(m) => println!("{path}: {m}"),
                Err(e) => {
                    println!("{path}: REJECTED: {e}");
                    ok = false;
                }
            }
        }
        return if ok {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
        if args.0.first().map(String::as_str) == Some("catalog-push") {
        args.0.remove(0);
        let token = args.value("--token").or_else(|| std::env::var("HUB_TOKEN").ok()).unwrap_or_default();
        let source = match (args.value("--from"), args.value("--dir")) {
            (_, Some(d)) => Some(push::Source::Dir(d.into())),
            (Some(u), None) => Some(push::Source::Url(u)),
            _ => None,
        };
        let fetch = !args.flag("--no-fetch");
        let Some(url) = (!args.0.is_empty()).then(|| args.0.remove(0)) else {
            eprint!("{USAGE}");
            return ExitCode::from(2);
        };
        return match push::push(&url, &token, source, fetch) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.0.first().map(String::as_str) == Some("ota-upload") {
        args.0.remove(0);
        let token = args.value("--token").or_else(|| std::env::var("HUB_TOKEN").ok()).unwrap_or_default();
        let name = args.value("--name");
        let min = args.value("--min-file-version").and_then(|v| parse_u32(&v));
        let max = args.value("--max-file-version").and_then(|v| parse_u32(&v));
        let replace = args.flag("--replace");
        let (Some(url), Some(path)) = (args.0.first().cloned(), args.0.get(1).cloned()) else {
            eprint!("{USAGE}");
            return ExitCode::from(2);
        };
        return match ota::upload(&url, &token, &path, name, (min, max), replace) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.0.first().map(String::as_str) == Some("ota-stream") {
        args.0.remove(0);
        let token = args.value("--token").or_else(|| std::env::var("HUB_TOKEN").ok()).unwrap_or_default();
        let device = args.value("--device");
        let (Some(url), Some(path)) = (args.0.first().cloned(), args.0.get(1).cloned()) else {
            eprint!("{USAGE}");
            return ExitCode::from(2);
        };
        return match ota::stream(&url, &token, &path, device) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.0.first().map(String::as_str) == Some("ota-make") {
        args.0.remove(0);
        let num = |a: &mut Args, k: &str| a.value(k).and_then(|v| parse_u32(&v));
        let (m, t, v) = (num(&mut args, "--manufacturer"), num(&mut args, "--image-type"), num(&mut args, "--version"));
        let label = args.value("--label").unwrap_or_default();
        let hw = args.value("--hw").and_then(|r| {
            let (a, b) = r.split_once('-')?;
            Some((parse_u32(a)? as u16, parse_u32(b)? as u16))
        });
        let (Some(m), Some(t), Some(v), Some(input), Some(out)) = (m, t, v, args.0.first().cloned(), args.0.get(1).cloned()) else {
            eprint!("{USAGE}");
            return ExitCode::from(2);
        };
        let image = match std::fs::read(&input) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("{input}: {e}");
                return ExitCode::FAILURE;
            }
        };
        let f = ota::make(&image, m as u16, t as u16, v, &label, hw);
        if let Err(e) = std::fs::write(&out, &f) {
            eprintln!("{out}: {e}");
            return ExitCode::FAILURE;
        }
        println!("{out}: {} B, manufacturer 0x{m:04X} image type 0x{t:04X} file version 0x{v:08X}", f.len());
        return ExitCode::SUCCESS;
    }
    if args.0.first().map(String::as_str) == Some("store") {
        args.0.remove(0);
        return match store::main(std::mem::take(&mut args.0)) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.0.first().map(String::as_str) == Some("import") {
        args.0.remove(0);
        return match import::main(std::mem::take(&mut args.0)) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        };
    }
    if args.0.first().map(String::as_str) == Some("ws-call") {
        args.0.remove(0);
        let token = args
            .value("--token")
            .or_else(|| std::env::var("HUB_TOKEN").ok())
            .unwrap_or_default();
        let listen = Duration::from_secs(
            args.value("--listen")
                .and_then(|s| s.parse().ok())
                .unwrap_or(0),
        );
        let Some(url) = (!args.0.is_empty()).then(|| args.0.remove(0)) else {
            eprint!("{USAGE}");
            return ExitCode::from(2);
        };
        return match serve::ws_call(&url, &token, &args.0, listen) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        };
    }

    let mut cfg = HubConfig::default();
    cfg.driver.host_name = "hubctl".into();
    if args.flag("--read-only") {
        cfg.resume = ResumePolicy::read_only();
    }
    cfg.resume.hold_trial = args.flag("--hold-trial");
    HOLD_TRIAL.store(cfg.resume.hold_trial, std::sync::atomic::Ordering::Relaxed);
    let store = match args.value("--store") {
        Some(p) => match FileFlash::open(p.as_ref(), JOURNAL_BYTES / SECTOR, SECTOR)
            .and_then(|f| Store::open(Box::new(f)))
        {
            Ok(s) => s,
            Err(e) => {
                eprintln!("{p}: {e}");
                return ExitCode::from(2);
            }
        },
        None => Store::volatile(),
    };
    let sim = args.flag("--sim");
    let demo = args.flag("--sim-demo");
    let sim_devices = args.flag("--sim-devices");
    let sim_ts011f = args.flag("--sim-ts011f");
    let sim_z2m_devices = args.flag("--sim-z2m-devices") || sim_ts011f;
    let sim_ota = args.flag("--sim-ota");
    SIM_CRASH.store(args.flag("--sim-crash"), std::sync::atomic::Ordering::Relaxed);
    let _ = OTA_STORE.set(args.value("--ota-store"));
    let write_chunk = match args.value("--write-chunk") {
        None => WriteChunk::Auto,
        Some(v) => match WriteChunk::parse(&v) {
            Some(w) => w,
            None => {
                eprintln!("--write-chunk {v}: auto, or 0 to {MAX_WRITE_CHUNK} bytes");
                return ExitCode::from(2);
            }
        },
    };
    match args.value("--backend").as_deref() {
        None | Some("zrhp") => {}
        Some("ezsp") => {
            if demo || sim_z2m_devices || sim_ota || args.0.iter().any(|a| a == "--sim-unsupported") {
                eprintln!("--backend ezsp: --sim-demo, --sim-z2m-devices, --sim-ota and --sim-unsupported are ZRHP simulator options");
                return ExitCode::from(2);
            }
            return match run_ezsp(store, sim, sim_devices, args) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("error: {e}");
                    ExitCode::FAILURE
                }
            };
        }
        Some("znp") => {
            if demo || sim_z2m_devices || sim_ota || args.0.iter().any(|a| a == "--sim-unsupported") {
                eprintln!("--backend znp: --sim-demo, --sim-z2m-devices, --sim-ota and --sim-unsupported are ZRHP simulator options");
                return ExitCode::from(2);
            }
            let serial = args.value("--serial");
            return match run_znp(store, sim, sim_devices, serial, write_chunk, args) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("error: {e}");
                    ExitCode::FAILURE
                }
            };
        }
        Some(other) => {
            eprintln!("--backend {other}: zrhp, ezsp or znp");
            return ExitCode::from(2);
        }
    }
    let serial = args.value("--serial");
    let tcp = args.value("--tcp");
    // `probe`'s own options may come before it (`--baud N probe`).
    let mut rest = Args(args.0.clone());
    let probe_baud = rest.value("--baud").and_then(|b| b.parse().ok());
    let probe_reset = rest.flag("--reset");
    if rest.0.first().map(String::as_str) == Some("probe") {
        return match probe(serial, tcp, probe_baud, probe_reset) {
            Ok(true) => ExitCode::SUCCESS,
            Ok(false) => ExitCode::FAILURE,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::from(2)
            }
        };
    }
    let remote_baud = args.0.iter().any(|a| a == "--baud");
    let baud = args
        .value("--baud")
        .and_then(|b| b.parse().ok())
        .unwrap_or(921_600u32);
    let mut sim_ncp = None;
    let hub = if sim {
        let (host, ncp) = pipe::pair();
        let s = SimNcp::start(ncp);
        if let Some(list) = args.value("--sim-unsupported") {
            let ids: Vec<u16> = list
                .split(',')
                .filter_map(|x| parse_u32(x.trim()))
                .map(|x| x as u16)
                .collect();
            s.with(|st| st.unsupported = ids);
        }
        if sim_ota {
            hub_host::simota::start(&s);
        }
        sim_ncp = Some(s);
        let (rx, tx) = host.split();
        cfg.driver.lines = vec![Line::BR_DEFAULT];
        Hub::start(cfg, rx, CountingTx(tx), None, store, urandom())
    } else if let Some(t) = tcp {
        let link = match tcp_link(&t) {
            Ok(l) => l,
            Err(e) => {
                eprintln!("--tcp {t}: {e}");
                return ExitCode::from(2);
            }
        };
        hub_link::zrhp::driver(&mut cfg.driver, remote_baud.then_some(baud));
        cfg.remote = Some(std::sync::Arc::new(link.clone()));
        let hub = Hub::start(
            cfg,
            link.port(),
            CountingTx(link.port()),
            None,
            store,
            urandom(),
        );
        hub_link::zrhp::attach(&link, &hub);
        let _ = REMOTE.set(link);
        hub
    } else if let Some(path) = serial {
        let port = match serialport::new(&path, baud)
            .timeout(Duration::from_millis(50))
            .open()
        {
            Ok(p) => p,
            Err(e) => {
                eprintln!("{path}: {e}");
                return ExitCode::from(2);
            }
        };
        let mut port = port;
        let _ = port.write_data_terminal_ready(true);
        let _ = port.write_request_to_send(true);
        let (Ok(rx), Ok(lines)) = (port.try_clone(), port.try_clone()) else {
            eprintln!("{path}: cannot clone the port");
            return ExitCode::from(2);
        };
        // The desktop side sets the rate only; the bridge owns RTS/CTS.
        cfg.driver.lines = vec![
            Line { baud, flow: false },
            Line {
                baud: 460_800,
                flow: false,
            },
        ];
        cfg.driver.lines.dedup();
        let chunking = write_chunk.resolve(&path);
        log::info!("{path}: {baud} Bd, {chunking}");
        WRITE_CHUNK.store(chunking.bytes, Ordering::Relaxed);
        Hub::start(
            cfg,
            SerialRx(rx),
            CountingTx(SerialTx(port, chunking.bytes)),
            Some(Box::new(BridgeLines(lines))),
            store,
            urandom(),
        )
    } else {
        eprint!("{USAGE}");
        return ExitCode::from(2);
    };
    let mut result = match sim_ncp.as_ref().filter(|_| demo) {
        Some(sim) => platform::sim_demo(&hub, sim),
        None => Ok(()),
    };
    if let Some(sim) = sim_ncp.as_ref().filter(|_| result.is_ok()) {
        if sim_z2m_devices {
            result = simdev_z2m::start(&hub, sim, sim_ts011f);
        } else if sim_devices {
            result = simdev::start(&hub, sim);
        }
    }
    let result = result.and_then(|()| run(&hub, args));
    if let Some(l) = REMOTE.get() {
        log::info!("{}", l.status().summary());
    }
    let c = hub.client().counters();
    log::info!(
        "host link: tx {} retx {} rx {} bad {} dup {} rto {}",
        c.tx_frames,
        c.tx_retransmissions,
        c.rx_frames,
        c.rx_bad_frame,
        c.rx_duplicate,
        c.tx_rto_expiries
    );
    hub.shutdown();
    let _ = hub
        .client()
        .wait_state(Duration::from_secs(1), |s| s == SessionState::Stopped);
    if let Some(s) = sim_ncp {
        s.stop();
    }
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(a: &str, budget: Option<u32>) -> Result<EchoLoad, String> {
        let mut args = Args(a.split_whitespace().map(String::from).collect());
        let load = EchoLoad::parse(&mut args, budget);
        assert!(
            args.0.iter().all(|a| !a.starts_with("--echo")),
            "{a}: options left"
        );
        load
    }

    #[test]
    fn echo_sizes_and_depths() {
        assert_eq!(load("100", None), Ok(EchoLoad { size: 32, depth: 1 }));
        assert_eq!(
            load("--echo-size 64 --echo-depth 8", None),
            Ok(EchoLoad { size: 64, depth: 8 })
        );
        for bad in ["--echo-size 65", "--echo-size 0", "--echo-size 300"] {
            assert!(
                load(bad, None).unwrap_err().contains("1 to 64 bytes"),
                "{bad}"
            );
        }
        assert!(load("--echo-depth 0", None).is_err());
        // Within the NCP's response budget (zigbee-rs NCP: 896 B) only.
        assert_eq!(
            load("--echo-size 64 --echo-depth 12", Some(896)),
            Ok(EchoLoad {
                size: 64,
                depth: 12
            })
        );
        let e = load("--echo-size 64 --echo-depth 13", Some(896)).unwrap_err();
        assert!(e.contains("936 B") && e.contains("BUSY"), "{e}");
    }
}
