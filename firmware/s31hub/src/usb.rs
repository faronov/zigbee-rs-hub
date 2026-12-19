//! The USB host port (the board's USB 2.0 Type-A, the S31's high-speed
//! USB OTG in host mode; `board::usb_host`) as a serial port to a Zigbee
//! dongle: [`UsbSerial`], one type for the hub's backends (the ZRHP
//! driver's `PortRx`/`PortTx`, the EZSP host's `Transport`).
//!
//! **Stack.** esp-usb's USB Host Library (`espressif/usb`, ESP-IDF 6 ships
//! none) and CDC-ACM host driver (`espressif/usb_host_cdc_acm` 2.4.1,
//! managed components: Cargo.toml). Their tasks run on core 0 (the
//! in-process NCP's thread is core 1's): `usb-lib` (the library's events,
//! the OTG interrupt allocated there), the driver's `USB-CDC` (transfer
//! callbacks: [`on_rx`], [`on_event`], [`on_new_dev`]) and `usb-dev` (opens
//! and closes devices: the callbacks may not).
//!
//! **Devices** (one at a time; the first one attached):
//!
//! - CDC-ACM (any VID:PID): a zigbee-rs NCP's native USB CDC-ACM (the
//!   nRF52840 dongle: line coding ignored, no DTR needed), CDC bridges
//!   such as the WCH CH9102F. Line coding 8N1 at the line's rate, DTR and
//!   RTS asserted together (one request, as a host's open does).
//! - Silicon Labs CP210x (10C4:EA60/EA70/EA71, e.g. the Home Assistant
//!   Connect ZBT-1's CP2102N): its vendor interface's bulk endpoints
//!   through the CDC-ACM driver's open, and the vendor requests here
//!   ([`cp210x`]): `IFC_ENABLE`, `SET_BAUDRATE`, `SET_LINE_CTL` (8N1),
//!   `SET_FLOW` (RTS/CTS when the stick wires it), `SET_MHS` (DTR, and RTS
//!   without flow control).
//! - CH34x and FTDI vendor protocols are not built (no Zigbee stick in
//!   scope uses them; the ZBDongle-E's CH9102F is CDC-ACM).
//!
//! **Data.** Received bytes are copied by the driver's callback into one
//! bounded ring ([`RX_RING`], allocated once; bytes beyond it are dropped
//! and counted) and wake the reader (a condition variable, and the ZRHP
//! driver's bell). Writes block at most [`TX_TIMEOUT_MS`]. USB DMA buffers
//! are the driver's (internal RAM: `CONFIG_USB_HOST_DWC_DMA_CAP_MEMORY_IN_PSRAM`
//! stays off).
//!
//! **Unplug and re-plug.** The device's loss closes it; every open and
//! every loss changes [`GEN`], and each half of a port reports one error
//! (`ConnectionReset`) at its next use after a change, so the backend sees
//! the link lost and starts a new session. While no device is attached,
//! reads time out (`Ok(0)`) and writes are dropped (counted): the backend
//! sees a silent NCP, without an error per frame. A re-plugged device is
//! opened again with the last line set.
//!
//! **No reset line.** A USB-UART bridge's DTR/RTS are not an NCP's reset
//! (the CP2102N of the ZBT-1 cannot reset its EFR32), so no `NcpControl`
//! or EZSP `NcpLine` is given: ZRHP's watchdog uses `SYS_RESET`, EZSP's a
//! new session (ASH reset), and a hard reset answers unsupported.

use std::ffi::{CStr, c_void};
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed, Ordering::SeqCst};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use esp_idf_svc::hal::cpu::Core;
use esp_idf_svc::hal::task::thread::{MallocCap, ThreadSpawnConfiguration};
use esp_idf_svc::sys;
use hub_ncp::transport::{Bell, BellSlot, Line, PortRx, PortTx};
use log::{info, warn};
use hub_devices::json;
use serde_json::Value as J;

/// Received bytes not read yet (bytes beyond are dropped and counted).
pub const RX_RING: usize = 8 * 1024;
/// The longest a write waits for the device.
pub const TX_TIMEOUT_MS: u32 = 1000;
/// The CDC-ACM driver's bulk OUT transfer (longer writes are split).
const OUT_BUFFER: usize = 512;
/// The core of the USB tasks.
const CORE: Core = Core::Core0;
/// `usb-lib`: below lwIP (18), above the hub's threads (5).
const LIB_PRIORITY: u8 = 15;
/// The driver's `USB-CDC` task: above the library's (esp-usb's examples).
const DRIVER_PRIORITY: u32 = 16;
const DRIVER_STACK: usize = 6 * 1024;
const LIB_STACK: usize = 4 * 1024;
const DEV_STACK: usize = 6 * 1024;
/// How long an open waits for the device it was told of.
const OPEN_TIMEOUT_MS: u32 = 1000;

/// How the device's serial port is driven.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Driver {
    /// USB CDC-ACM (native, or a CDC bridge).
    CdcAcm,
    /// Silicon Labs CP210x vendor protocol (AN571).
    Cp210x,
}

impl Driver {
    pub fn as_str(self) -> &'static str {
        match self {
            Driver::CdcAcm => "cdc-acm",
            Driver::Cp210x => "cp210x",
        }
    }

    fn of(vid: u16, pid: u16) -> Driver {
        if vid == cp210x::VID && cp210x::PIDS.contains(&pid) { Driver::Cp210x } else { Driver::CdcAcm }
    }
}

/// A device as attached. Its serial number is never read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub vid: u16,
    pub pid: u16,
    /// The product string (`None`: the device has none).
    pub product: Option<String>,
    pub driver: Driver,
    /// The USB address.
    addr: u8,
    /// High speed (else full or low).
    pub high_speed: bool,
}

impl Device {
    /// `VID:PID`, lower-case hex.
    pub fn id(&self) -> String {
        format!("{:04x}:{:04x}", self.vid, self.pid)
    }

    /// A UART behind the USB: the line's rate is real (the link paces by
    /// it). A native CDC-ACM device has no line (rate 0).
    pub fn bridge(&self) -> bool {
        self.driver == Driver::Cp210x || BRIDGES.contains(&(self.vid, self.pid))
    }

    /// RTS/CTS wired between the bridge and the radio: the Home Assistant
    /// Connect ZBT-1 (formerly SkyConnect), whose stock EmberZNet NCP runs
    /// at 115 200 Bd with hardware flow control (Home Assistant's
    /// `homeassistant_sky_connect` config flow: `ZIGBEE_BAUDRATE = 115200`,
    /// `flow_control` hardware; zigbee-rs `boards/ha-connect-zbt1`: CTS
    /// PB1, RTS PB0, 115 200 8N1 with hardware flow control).
    pub fn flow(&self) -> bool {
        self.driver == Driver::Cp210x
            && self.product.as_deref().is_some_and(|p| p.contains("SkyConnect") || p.contains("ZBT-1"))
    }

    pub fn to_json(&self) -> J {
        json!({
            "vid_pid": self.id(),
            "driver": self.driver.as_str(),
            "product": self.product,
            "speed": if self.high_speed { "high" } else { "full/low" },
            "bridge": self.bridge(),
            "rts_cts": self.flow(),
        })
    }

    fn describe(&self) -> String {
        format!("{} ({}, {})", self.id(), self.driver.as_str(), self.product.as_deref().unwrap_or("no product string"))
    }
}

/// CDC-ACM USB-UART bridges (VID, PID): WCH CH9102F/CH9102X (the SONOFF
/// ZBDongle-E's).
const BRIDGES: [(u16, u16); 2] = [(0x1A86, 0x55D4), (0x1A86, 0x55D3)];

/// The CP210x vendor protocol (Silicon Labs AN571 "CP210x Virtual COM Port
/// Interface" §5; request values as esp-usb's `usb_host_cp210x_vcp` 2.2.0
/// `usb_host_cp210x_vcp.c`, which has no `SET_FLOW`; the flow structure as
/// Linux `drivers/usb/serial/cp210x.c` `cp210x_set_flow_control`).
pub mod cp210x {
    pub const VID: u16 = 0x10C4;
    /// CP2101–CP2104 and CP2102N (EA60), CP2105 (EA70), CP2108 (EA71).
    pub const PIDS: [u16; 3] = [0xEA60, 0xEA70, 0xEA71];
    /// Vendor, interface, host to device.
    pub const WRITE_REQ: u8 = 0x41;
    pub const IFC_ENABLE: u8 = 0x00;
    pub const SET_LINE_CTL: u8 = 0x03;
    pub const SET_MHS: u8 = 0x07;
    pub const SET_FLOW: u8 = 0x13;
    pub const SET_BAUDRATE: u8 = 0x1E;
    /// `SET_LINE_CTL` 8N1: stop bits 0 (1), parity 0 (none) << 4, 8 data
    /// bits << 8.
    pub const LINE_8N1: u16 = 8 << 8;
    /// `ulControlHandshake`: DTR statically active.
    const DTR_ACTIVE: u32 = 0x01;
    /// `ulControlHandshake`: CTS handshake.
    const CTS_HANDSHAKE: u32 = 0x08;
    /// `ulFlowReplace`: RTS statically active.
    const RTS_ACTIVE: u32 = 0x40;
    /// `ulFlowReplace`: RTS for receive flow control.
    const RTS_FLOW_CTL: u32 = 0x80;

    /// `SET_FLOW`'s 16 bytes: `ulControlHandshake`, `ulFlowReplace`,
    /// `ulXonLimit`, `ulXoffLimit` (little endian). DTR active; with
    /// `rts_cts` CTS handshake and RTS as receive flow control, else RTS
    /// active.
    pub fn flow(rts_cts: bool) -> [u8; 16] {
        let (hs, repl) = if rts_cts { (DTR_ACTIVE | CTS_HANDSHAKE, RTS_FLOW_CTL) } else { (DTR_ACTIVE, RTS_ACTIVE) };
        let mut b = [0u8; 16];
        for (i, v) in [hs, repl, 128, 128].into_iter().enumerate() {
            b[4 * i..4 * i + 4].copy_from_slice(&v.to_le_bytes());
        }
        b
    }

    /// `SET_MHS`: DTR set (mask bit 8); RTS set (mask bit 9) unless RTS is
    /// the flow control's.
    pub fn mhs(rts_cts: bool) -> u16 {
        if rts_cts { 0x0101 } else { 0x0303 }
    }
}

/// The open device.
struct Open {
    hdl: sys::cdc_acm_dev_hdl_t,
    dev: Device,
    epoch: u32,
}

// The handle is the driver's, used under [`DEV`]'s lock.
unsafe impl Send for Open {}

/// The open device; held during a write and a control request.
static DEV: Mutex<Option<Open>> = Mutex::new(None);
/// Changes at every open and every loss ([`UsbSerial`]'s halves report it
/// once).
static GEN: AtomicU32 = AtomicU32::new(0);
/// The last device attached (also after its loss) and whether it is open.
static LAST: Mutex<Option<(Device, bool, Option<String>)>> = Mutex::new(None);
/// The line to apply (set by the backend; applied again at every open).
static LINE: Mutex<Line> = Mutex::new(Line { baud: 115_200, flow: false });
/// The line applied to the open device (`None`: none open, or not applied).
static APPLIED: Mutex<Option<Applied>> = Mutex::new(None);

/// What [`apply_line`] set on the open device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Applied {
    /// The rate (`None`: a CDC-ACM device without line coding).
    baud: Option<u32>,
    /// RTS/CTS: asked for and wired on the device.
    rts_cts: bool,
}
static BELL: BellSlot = BellSlot::new();
static EVENTS: OnceLock<SyncSender<Event>> = OnceLock::new();
static STARTED: OnceLock<Result<(), String>> = OnceLock::new();
/// What runs after every open.
type AttachHook = Box<dyn Fn(&Device) + Send + Sync>;
/// Called after every open (`crate::dongle`'s restart decision).
static ON_ATTACH: OnceLock<AttachHook> = OnceLock::new();
static INSTALLED: AtomicBool = AtomicBool::new(false);

struct Ring {
    buf: Vec<u8>,
    head: usize,
    len: usize,
}

impl Ring {
    fn push(&mut self, data: &[u8]) -> usize {
        let cap = self.buf.len();
        let n = data.len().min(cap - self.len);
        for (i, b) in data[..n].iter().enumerate() {
            self.buf[(self.head + self.len + i) % cap] = *b;
        }
        self.len += n;
        n
    }

    fn pop(&mut self, out: &mut [u8]) -> usize {
        let cap = self.buf.len();
        let n = out.len().min(self.len);
        for (i, o) in out[..n].iter_mut().enumerate() {
            *o = self.buf[(self.head + i) % cap];
        }
        self.head = (self.head + n) % cap.max(1);
        self.len -= n;
        n
    }

    fn clear(&mut self) {
        (self.head, self.len) = (0, 0);
    }
}

static RX: Mutex<Ring> = Mutex::new(Ring { buf: Vec::new(), head: 0, len: 0 });
static RX_READY: Condvar = Condvar::new();

#[derive(Default)]
struct Stats {
    rx_bytes: AtomicU32,
    rx_dropped: AtomicU32,
    tx_bytes: AtomicU32,
    tx_errors: AtomicU32,
    tx_absent: AtomicU32,
    attaches: AtomicU32,
    detaches: AtomicU32,
    open_errors: AtomicU32,
    driver_errors: AtomicU32,
    ignored: AtomicU32,
}

static STATS: Stats = Stats {
    rx_bytes: AtomicU32::new(0),
    rx_dropped: AtomicU32::new(0),
    tx_bytes: AtomicU32::new(0),
    tx_errors: AtomicU32::new(0),
    tx_absent: AtomicU32::new(0),
    attaches: AtomicU32::new(0),
    detaches: AtomicU32::new(0),
    open_errors: AtomicU32::new(0),
    driver_errors: AtomicU32::new(0),
    ignored: AtomicU32::new(0),
};

enum Event {
    New(Device),
    Gone(u32),
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn esp(what: &str, e: sys::esp_err_t) -> Result<(), String> {
    if e == sys::ESP_OK {
        Ok(())
    } else {
        let name = unsafe { CStr::from_ptr(sys::esp_err_to_name(e)) }.to_string_lossy();
        Err(format!("{what}: {name}"))
    }
}

/// Spawns `f` on core 0 at `priority` (the USB tasks).
fn spawn_pinned(
    name: &'static CStr,
    stack: usize,
    priority: u8,
    f: impl FnOnce() + Send + 'static,
) -> Result<(), String> {
    let previous = ThreadSpawnConfiguration::get().unwrap_or_default();
    ThreadSpawnConfiguration {
        name: Some(name),
        stack_size: stack,
        priority,
        inherit: false,
        pin_to_core: Some(CORE),
        stack_alloc_caps: MallocCap::Internal | MallocCap::Cap8bit,
    }
    .set()
    .map_err(|e| format!("{}: thread configuration: {e}", name.to_string_lossy()))?;
    let spawned = std::thread::Builder::new().stack_size(stack).spawn(f);
    if let Err(e) = previous.set() {
        warn!("usb: the previous thread configuration was not restored: {e}");
    }
    spawned.map(drop).map_err(|e| format!("{}: {e}", name.to_string_lossy()))
}

/// Installs the USB host (once): the library on core 0, the CDC-ACM
/// driver, the device thread. Devices attached later are opened as they
/// come.
pub fn start() -> Result<(), String> {
    STARTED.get_or_init(install).clone()
}

fn install() -> Result<(), String> {
    lock(&RX).buf = vec![0; RX_RING];
    let (tx, rx) = mpsc::sync_channel(8);
    let _ = EVENTS.set(tx);
    // The library is installed on its own task, so the OTG interrupt is
    // allocated on core 0.
    let (done, installed) = mpsc::sync_channel(1);
    spawn_pinned(c"usb-lib", LIB_STACK, LIB_PRIORITY, move || lib_task(done))?;
    installed.recv_timeout(Duration::from_secs(5)).map_err(|_| "usb_host_install did not return".to_string())??;
    let driver = sys::cdc_acm_host_driver_config_t {
        driver_task_stack_size: DRIVER_STACK,
        driver_task_priority: DRIVER_PRIORITY,
        xCoreID: 0,
        new_dev_cb: Some(on_new_dev),
    };
    esp("cdc_acm_host_install", unsafe { sys::cdc_acm_host_install(&driver) })?;
    spawn_pinned(c"usb-dev", DEV_STACK, LIB_PRIORITY - 1, move || device_task(rx))?;
    // Connections only now, with the driver's client registered: a dongle
    // plugged in at power-up (VBUS is always on) is announced to it too.
    esp("usb_host_lib_set_root_port_power", unsafe { sys::usb_host_lib_set_root_port_power(true) })?;
    INSTALLED.store(true, SeqCst);
    info!("usb: host installed (USB 2.0 HS OTG, Type-A port; VBUS always on)");
    Ok(())
}

fn lib_task(done: SyncSender<Result<(), String>>) {
    let mut cfg: sys::usb_host_config_t = unsafe { core::mem::zeroed() };
    cfg.skip_phy_setup = false;
    // Powered (connections detected) once the CDC-ACM driver listens.
    cfg.root_port_unpowered = true;
    cfg.intr_flags = sys::ESP_INTR_FLAG_LOWMED as i32;
    let r = esp("usb_host_install", unsafe { sys::usb_host_install(&cfg) });
    let ok = r.is_ok();
    let _ = done.send(r);
    if !ok {
        return;
    }
    loop {
        let mut flags = 0u32;
        unsafe { sys::usb_host_lib_handle_events(u32::MAX, &mut flags) };
    }
}

/// Registers what happens after every open (once).
pub fn on_attach(f: impl Fn(&Device) + Send + Sync + 'static) {
    let _ = ON_ATTACH.set(Box::new(f));
}

/// The open device, if any.
pub fn device() -> Option<Device> {
    lock(&LAST).as_ref().filter(|(_, open, _)| *open).map(|(d, _, _)| d.clone())
}

/// Waits up to `timeout` for a device to be open.
pub fn wait_device(timeout: Duration) -> Option<Device> {
    let until = Instant::now() + timeout;
    loop {
        if let Some(d) = device() {
            return Some(d);
        }
        if Instant::now() >= until {
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Sets the line (rate, RTS/CTS) and applies it to the open device.
pub fn set_line(line: Line) -> io::Result<()> {
    *lock(&LINE) = line;
    let dev = lock(&DEV);
    match dev.as_ref() {
        Some(o) => apply_line(o, line).map_err(io::Error::other),
        None => Ok(()),
    }
}

/// The CDC interface index the device is opened on (CP210x: its first
/// interface; CDC-ACM: the communication interface 0).
const IFACE: u8 = 0;

fn request(hdl: sys::cdc_acm_dev_hdl_t, what: &str, req: u8, value: u16, data: &mut [u8]) -> Result<(), String> {
    let e = unsafe {
        sys::cdc_acm_host_send_custom_request(
            hdl,
            cp210x::WRITE_REQ,
            req,
            value,
            u16::from(IFACE),
            data.len() as u16,
            if data.is_empty() { core::ptr::null_mut() } else { data.as_mut_ptr() },
        )
    };
    esp(what, e)
}

fn apply_line(o: &Open, line: Line) -> Result<(), String> {
    *lock(&APPLIED) = None;
    let applied = match o.dev.driver {
        Driver::Cp210x => {
            // RTS/CTS wanted, and wired on this device (decided per open).
            let flow = line.flow && o.dev.flow();
            request(o.hdl, "CP210x SET_BAUDRATE", cp210x::SET_BAUDRATE, 0, &mut line.baud.to_le_bytes())?;
            request(o.hdl, "CP210x SET_LINE_CTL", cp210x::SET_LINE_CTL, cp210x::LINE_8N1, &mut [])?;
            request(o.hdl, "CP210x SET_FLOW", cp210x::SET_FLOW, 0, &mut cp210x::flow(flow))?;
            request(o.hdl, "CP210x SET_MHS", cp210x::SET_MHS, cp210x::mhs(flow), &mut [])?;
            Applied { baud: Some(line.baud), rts_cts: flow }
        }
        Driver::CdcAcm => {
            let coding =
                sys::cdc_acm_line_coding_t { dwDTERate: line.baud, bCharFormat: 0, bParityType: 0, bDataBits: 8 };
            match unsafe { sys::cdc_acm_host_line_coding_set(o.hdl, &coding) } {
                sys::ESP_OK => Applied { baud: Some(line.baud), rts_cts: false },
                // A CDC device without line coding (no functional descriptors).
                sys::ESP_ERR_NOT_SUPPORTED => Applied { baud: None, rts_cts: false },
                e => return esp("SET_LINE_CODING", e),
            }
        }
    };
    *lock(&APPLIED) = Some(applied);
    Ok(())
}

/// After the open: enable the interface (CP210x), the line, DTR/RTS.
fn configure(o: &Open) -> Result<(), String> {
    if o.dev.driver == Driver::Cp210x {
        request(o.hdl, "CP210x IFC_ENABLE", cp210x::IFC_ENABLE, 1, &mut [])?;
    }
    apply_line(o, *lock(&LINE))?;
    if o.dev.driver == Driver::CdcAcm {
        // Both together, as a host's open: a DTR/RTS auto-reset circuit
        // sees no edge that resets or enters a bootloader.
        match unsafe { sys::cdc_acm_host_set_control_line_state(o.hdl, true, true) } {
            sys::ESP_OK | sys::ESP_ERR_NOT_SUPPORTED => {}
            e => esp("SET_CONTROL_LINE_STATE", e)?,
        }
    }
    Ok(())
}

fn device_task(events: Receiver<Event>) {
    while let Ok(ev) = events.recv() {
        match ev {
            Event::New(d) => attach(d),
            Event::Gone(epoch) => detach(epoch),
        }
    }
}

fn attach(d: Device) {
    let mut dev = lock(&DEV);
    if let Some(o) = dev.as_ref() {
        STATS.ignored.fetch_add(1, Relaxed);
        warn!("usb: {} ignored: {} is in use (one dongle at a time)", d.describe(), o.dev.id());
        return;
    }
    let epoch = GEN.load(SeqCst).wrapping_add(1);
    let cfg = sys::cdc_acm_host_open_config_t {
        vid: d.vid,
        pid: d.pid,
        interface_idx: IFACE,
        dev_addr: d.addr,
        connection_timeout_ms: OPEN_TIMEOUT_MS,
        out_buffer_size: OUT_BUFFER,
        in_buffer_size: 0,
        event_cb: Some(on_event),
        data_cb: Some(on_rx),
        user_arg: epoch as usize as *mut c_void,
    };
    let mut hdl: sys::cdc_acm_dev_hdl_t = core::ptr::null_mut();
    let opened = esp("cdc_acm_host_open", unsafe { sys::cdc_acm_host_open_v2(&cfg, &mut hdl) });
    let o = Open { hdl, dev: d.clone(), epoch };
    let r = opened.and_then(|()| {
        lock(&RX).clear();
        // Bytes of this device count from here.
        GEN.store(epoch, SeqCst);
        configure(&o)
    });
    match r {
        Ok(()) => {
            STATS.attaches.fetch_add(1, Relaxed);
            info!(
                "usb: {} attached ({} speed), opened as a serial port",
                d.describe(),
                if d.high_speed { "high" } else { "full" }
            );
            *dev = Some(o);
            *lock(&LAST) = Some((d.clone(), true, None));
        }
        Err(why) => {
            STATS.open_errors.fetch_add(1, Relaxed);
            warn!("usb: {}: not opened: {why}", d.describe());
            if !o.hdl.is_null() {
                unsafe { sys::cdc_acm_host_close(o.hdl) };
            }
            *lock(&APPLIED) = None;
            GEN.store(epoch.wrapping_add(1), SeqCst);
            *lock(&LAST) = Some((d, false, Some(why)));
            return;
        }
    }
    drop(dev);
    RX_READY.notify_all();
    BELL.ring();
    if let Some(f) = ON_ATTACH.get() {
        f(&d);
    }
}

fn detach(epoch: u32) {
    let mut dev = lock(&DEV);
    let Some(o) = dev.take_if(|o| o.epoch == epoch) else { return };
    unsafe { sys::cdc_acm_host_close(o.hdl) };
    *lock(&APPLIED) = None;
    GEN.store(epoch.wrapping_add(1), SeqCst);
    STATS.detaches.fetch_add(1, Relaxed);
    if let Some(last) = lock(&LAST).as_mut() {
        last.1 = false;
    }
    drop(dev);
    lock(&RX).clear();
    warn!("usb: {} detached", o.dev.describe());
    RX_READY.notify_all();
    BELL.ring();
}

/// UTF-16LE string descriptor to text (at most 48 characters).
///
/// # Safety
///
/// `d` is null or a valid string descriptor.
unsafe fn string(d: *const sys::usb_str_desc_t) -> Option<String> {
    if d.is_null() {
        return None;
    }
    let len = usize::from(unsafe { (*d).bLength }).saturating_sub(2) / 2;
    let units = unsafe { core::slice::from_raw_parts(d.cast::<u8>().add(2), len * 2) };
    let s: String = char::decode_utf16(units.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).take(48))
        .map(|c| c.unwrap_or('?'))
        .collect();
    Some(s.trim().to_string()).filter(|s| !s.is_empty())
}

/// A new device (the USB host's context: nothing opened here).
unsafe extern "C" fn on_new_dev(dev: sys::usb_device_handle_t) {
    let mut desc: *const sys::usb_device_desc_t = core::ptr::null();
    let mut info: sys::usb_device_info_t = unsafe { core::mem::zeroed() };
    if unsafe { sys::usb_host_get_device_descriptor(dev, &mut desc) } != sys::ESP_OK
        || desc.is_null()
        || unsafe { sys::usb_host_device_info(dev, &mut info) } != sys::ESP_OK
    {
        return;
    }
    let desc = unsafe { &*desc };
    // A hub is not a dongle (hubs are not enabled: CONFIG_USB_HOST_HUBS_SUPPORTED).
    if desc.bDeviceClass == 0x09 {
        return;
    }
    let d = Device {
        vid: desc.idVendor,
        pid: desc.idProduct,
        product: unsafe { string(info.str_desc_product) },
        driver: Driver::of(desc.idVendor, desc.idProduct),
        addr: info.dev_addr,
        high_speed: info.speed == sys::usb_speed_t_USB_SPEED_HIGH,
    };
    if let Some(tx) = EVENTS.get() {
        let _ = tx.try_send(Event::New(d));
    }
}

/// Device events (the driver's task): its loss is handed to `usb-dev`.
unsafe extern "C" fn on_event(ev: *const sys::cdc_acm_host_dev_event_data_t, arg: *mut c_void) {
    let ev = unsafe { &*ev };
    match ev.type_ {
        sys::cdc_acm_host_dev_event_t_CDC_ACM_HOST_DEVICE_DISCONNECTED => {
            if let Some(tx) = EVENTS.get() {
                let _ = tx.try_send(Event::Gone(arg as usize as u32));
            }
        }
        sys::cdc_acm_host_dev_event_t_CDC_ACM_HOST_ERROR => {
            STATS.driver_errors.fetch_add(1, Relaxed);
        }
        _ => {}
    }
}

/// Received bytes (the driver's task): into the ring, the reader woken.
/// `true`: the driver's buffer is free again.
unsafe extern "C" fn on_rx(data: *const u8, len: usize, arg: *mut c_void) -> bool {
    // A closed device's late transfer.
    if arg as usize as u32 != GEN.load(SeqCst) || data.is_null() {
        return true;
    }
    let bytes = unsafe { core::slice::from_raw_parts(data, len) };
    let n = lock(&RX).push(bytes);
    STATS.rx_bytes.fetch_add(n as u32, Relaxed);
    if n < len {
        STATS.rx_dropped.fetch_add((len - n) as u32, Relaxed);
    }
    RX_READY.notify_all();
    BELL.ring();
    true
}

/// One end of the dongle's serial port: a receive half, a transmit half,
/// or (EZSP) both. Each reports a device change once ([`GEN`]).
pub struct UsbSerial {
    seen: u32,
    bell: Option<Bell>,
}

impl Default for UsbSerial {
    fn default() -> Self {
        Self::new()
    }
}

impl UsbSerial {
    pub fn new() -> Self {
        Self { seen: GEN.load(SeqCst), bell: None }
    }

    /// The device changed since this end's last use: once.
    fn changed(&mut self) -> Option<io::Error> {
        let now = GEN.load(SeqCst);
        if now == self.seen {
            return None;
        }
        self.seen = now;
        let what = if lock(&DEV).is_some() { "USB dongle attached again" } else { "USB dongle detached" };
        Some(io::Error::new(io::ErrorKind::ConnectionReset, what))
    }

    fn read_ring(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        if let Some(e) = self.changed() {
            return Err(e);
        }
        let until = Instant::now() + timeout;
        let mut rx = lock(&RX);
        loop {
            let n = rx.pop(buf);
            if n > 0 {
                return Ok(n);
            }
            if GEN.load(SeqCst) != self.seen {
                drop(rx);
                return Err(self.changed().unwrap_or_else(|| io::ErrorKind::ConnectionReset.into()));
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(0);
            }
            rx = RX_READY.wait_timeout(rx, left).unwrap_or_else(|p| p.into_inner()).0;
        }
    }

    fn write(&mut self, data: &[u8]) -> io::Result<()> {
        if let Some(e) = self.changed() {
            return Err(e);
        }
        if data.is_empty() {
            return Ok(());
        }
        let dev = lock(&DEV);
        let Some(o) = dev.as_ref() else {
            STATS.tx_absent.fetch_add(data.len() as u32, Relaxed);
            return Ok(());
        };
        let e = unsafe { sys::cdc_acm_host_data_tx_blocking(o.hdl, data.as_ptr(), data.len(), TX_TIMEOUT_MS) };
        match e {
            sys::ESP_OK => {
                STATS.tx_bytes.fetch_add(data.len() as u32, Relaxed);
                Ok(())
            }
            sys::ESP_ERR_TIMEOUT => {
                STATS.tx_errors.fetch_add(1, Relaxed);
                Err(io::Error::new(io::ErrorKind::TimedOut, "USB write: no room within 1 s"))
            }
            e => {
                STATS.tx_errors.fetch_add(1, Relaxed);
                Err(io::Error::other(esp("USB write", e).unwrap_err()))
            }
        }
    }

    fn clear(&mut self) {
        lock(&RX).clear();
    }
}

impl PortRx for UsbSerial {
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        self.read_ring(buf, timeout)
    }

    fn clear_input(&mut self) -> io::Result<()> {
        self.clear();
        Ok(())
    }

    fn set_bell(&mut self, bell: Option<Bell>) -> bool {
        if let Some(old) = self.bell.take() {
            BELL.clear(&old);
        }
        if let Some(b) = bell {
            BELL.install(b.clone());
            self.bell = Some(b);
        }
        true
    }
}

impl PortTx for UsbSerial {
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        self.write(data)
    }

    fn set_line(&mut self, line: Line) -> io::Result<()> {
        set_line(line)
    }

    fn line_rate(&self, line: Line) -> u32 {
        if lock(&LAST).as_ref().is_some_and(|(d, _, _)| d.bridge()) { line.baud } else { 0 }
    }
}

impl hub_ezsp::Transport for UsbSerial {
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        self.write(data)
    }

    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        self.read_ring(buf, timeout)
    }

    fn discard_input(&mut self) -> io::Result<()> {
        self.clear();
        Ok(())
    }
}

/// `hub/system` `radio.usb`: `line` as applied to the open device (null:
/// none open), `line_requested` as the backend set it.
pub fn status_json() -> J {
    let line = *lock(&LINE);
    let applied = *lock(&APPLIED);
    let last = lock(&LAST).clone();
    let s = &STATS;
    json!({
        "host": match STARTED.get() {
            Some(Ok(())) => "installed".to_string(),
            Some(Err(e)) => format!("error: {e}"),
            None => "not started".to_string(),
        },
        "device": last.as_ref().map(|(d, open, err)| {
            let mut j = d.to_json();
            j["attached"] = (*open).into();
            j["error"] = err.clone().into();
            j
        }),
        "line": applied.map(|a| json!({"baud": a.baud, "rts_cts": a.rts_cts})),
        "line_requested": {"baud": line.baud, "rts_cts": line.flow},
        "stats": {
            "rx_bytes": s.rx_bytes.load(Relaxed),
            "rx_dropped": s.rx_dropped.load(Relaxed),
            "tx_bytes": s.tx_bytes.load(Relaxed),
            "tx_errors": s.tx_errors.load(Relaxed),
            "tx_dropped_detached": s.tx_absent.load(Relaxed),
            "attaches": s.attaches.load(Relaxed),
            "detaches": s.detaches.load(Relaxed),
            "open_errors": s.open_errors.load(Relaxed),
            "driver_errors": s.driver_errors.load(Relaxed),
            "ignored_devices": s.ignored.load(Relaxed),
        },
    })
}

/// The console's view of the port.
pub fn text() -> String {
    let s = &STATS;
    let mut t = match lock(&LAST).as_ref() {
        Some((d, true, _)) => format!("  usb: {} attached\r\n", d.describe()),
        Some((d, false, Some(e))) => format!("  usb: {} not opened: {e}\r\n", d.describe()),
        Some((d, false, None)) => format!("  usb: {} detached\r\n", d.describe()),
        None if INSTALLED.load(SeqCst) => "  usb: no device attached\r\n".into(),
        None => format!("  usb: host {}\r\n", status_json()["host"].as_str().unwrap_or_default()),
    };
    let line = match *lock(&APPLIED) {
        Some(Applied { baud: Some(b), rts_cts }) => format!("{b} Bd{}", if rts_cts { " RTS/CTS" } else { "" }),
        Some(Applied { baud: None, .. }) => "no line coding".into(),
        None => "not applied".into(),
    };
    t += &format!(
        "  line {}; rx {} B (dropped {}), tx {} B (errors {}, dropped while detached {}); attaches {} detaches {} open errors {}\r\n",
        line,
        s.rx_bytes.load(Relaxed),
        s.rx_dropped.load(Relaxed),
        s.tx_bytes.load(Relaxed),
        s.tx_errors.load(Relaxed),
        s.tx_absent.load(Relaxed),
        s.attaches.load(Relaxed),
        s.detaches.load(Relaxed),
        s.open_errors.load(Relaxed)
    );
    t
}
