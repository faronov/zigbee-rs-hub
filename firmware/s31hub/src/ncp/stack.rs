//! The in-process NCP's composition and loop: zigbee-rs's Trust Center
//! coordinator (`ncp_coordinator_app::setup::compose_scoped`) on the S31's
//! own 802.15.4 radio (`esp_idf_radio::IdfRadioPhy::into_parent_mac`), its
//! NV journals in `zbnv` ([`super::nv`]), the composed objects in PSRAM
//! ([`Slot`]s), and the NCP loop (`ncp_coordinator_app::serve::NcpLoop`)
//! over the pipe to the hub's ZRHP host ([`super::link`]), on the NCP
//! thread (core 1, [`super::start`]).
//!
//! Sessions ([`run`]): start the radio, compose, serve until a reset
//! (`SYS_RESET`, the NCP's own after a minute of failed stack steps, which it
//! tells the hub first, or the hub's [`super::Control`]: a hook's `Break`), tear
//! everything down (port, app and stores, GP store, security journal,
//! device with its MAC and radio, profile: `compose_scoped`), and compose
//! again in the same PSRAM slots with a new radio and a new dispatcher
//! (new session cookie). Only when that fails does the chip restart.

use core::cell::UnsafeCell;
use core::mem::MaybeUninit;
use core::ops::ControlFlow;
use core::sync::atomic::{AtomicBool, Ordering};

use esp_idf_radio::{IdfParentMac, IdfRadioPhy};
use esp_idf_svc::sys;
use hub_ncp::transport::pipe::End;
use log::{error, info, warn};
use ncp_coordinator_app::platform::{NcpPlatform, StackUsage};
use ncp_coordinator_app::setup::{
    self, CoordinatorConfig, CoordinatorMac, CoordinatorParts, CoordinatorSlots, CoordinatorStores, NcpProfile,
};
use ncp_coordinator_app::{LogRing, Ncp, NcpClock, NcpHooks, NcpIdentity, NcpLoop, PlatformRequest};
use router_app::{PersistentApsTables, RouterPolicy};
use zigbee_runtime::ZigbeeDevice;
use zigbee_runtime::role::Router;

use super::link::{self, Nap, PipeLink};
use super::nv;

type Mac = IdfParentMac;
type Device = ZigbeeDevice<Mac, Router>;
type App = setup::AppOf<'static, Parts>;
type Port = setup::PortOf<'static, Parts>;

/// LOG endpoint records: the NCP's log lines go to the hub's own log (one
/// `log` logger per image), so the ring stays empty; the smallest one.
const LOG_RECORDS: usize = 4;
static LOG: LogRing<LOG_RECORDS> = LogRing::new();

/// Coordinator policy, as zigbee-rs's ESP32 NCP (`POLICY`): 2 ms receive
/// slices while the stack has work; while the network is idle its
/// time-driven maintenance runs every 250 ms and an idle receive window
/// lasts until then. The pipe's bell ends it at once (`host_wake`,
/// [`Hooks::HOST_WAKE`], [`super::link`]) and the host link's own deadlines
/// bound it, so the long idle window adds no host latency; on the one-core
/// C5 the CPU it saves is the hub's.
static POLICY: RouterPolicy = RouterPolicy {
    max_receive_slice_us: 2_000,
    join_retry_initial_ms: 5_000,
    join_retry_max_ms: 60_000,
    secure_rejoin_failure_limit: 0,
    idle_maintenance_ms: 250,
};

const CONFIG: CoordinatorConfig =
    CoordinatorConfig { manufacturer: super::MANUFACTURER, model: super::MODEL, policy: &POLICY };

/// Security-journal role tag of the coordinator NCP, zigbee-rs's ESP32
/// NCP's (`ROLE_TAG`): the same `zbnv` layout, the same role.
const ROLE_TAG: u16 = 0x5203;

/// Storage of one composed object, in PSRAM (`.ext_ram.bss`, zeroed by
/// ESP-IDF at start-up). Nothing the radio interrupt touches is here:
/// esp-idf-radio keeps the receive ring, the TX frame and the TX/ED state
/// in its own `.dram1.zrs_idf_*` statics (internal RAM).
struct Slot<T>(UnsafeCell<MaybeUninit<T>>);

// Handed out once, to the NCP thread ([`slots`]).
unsafe impl<T> Sync for Slot<T> {}

impl<T> Slot<T> {
    const fn new() -> Self {
        Self(UnsafeCell::new(MaybeUninit::uninit()))
    }
}

#[unsafe(link_section = ".ext_ram.bss.zrs_ncp_profile")]
static PROFILE: Slot<NcpProfile> = Slot::new();
#[unsafe(link_section = ".ext_ram.bss.zrs_ncp_device")]
static DEVICE: Slot<Device> = Slot::new();
#[unsafe(link_section = ".ext_ram.bss.zrs_ncp_security")]
static SECURITY: Slot<nv::SecurityStore> = Slot::new();
#[unsafe(link_section = ".ext_ram.bss.zrs_ncp_app")]
static APP: Slot<App> = Slot::new();
#[unsafe(link_section = ".ext_ram.bss.zrs_ncp_green_power")]
static GREEN_POWER: Slot<nv::GreenPowerStore> = Slot::new();
#[unsafe(link_section = ".ext_ram.bss.zrs_ncp_port")]
static PORT: Slot<Port> = Slot::new();
#[unsafe(link_section = ".ext_ram.bss.zrs_ncp_ncp")]
static NCP: Slot<Ncp<LOG_RECORDS>> = Slot::new();

/// The slots, taken: the coordinator's (uninitialised between sessions)
/// and the dispatcher's (overwritten by each session's).
struct Slots {
    coordinator: CoordinatorSlots<'static, Parts>,
    ncp: &'static mut MaybeUninit<Ncp<LOG_RECORDS>>,
}

static TAKEN: AtomicBool = AtomicBool::new(false);

/// Every slot, once per boot.
fn slots() -> Option<Slots> {
    if TAKEN.swap(true, Ordering::AcqRel) {
        return None;
    }
    // SAFETY: handed out once (TAKEN); each slot is a distinct static.
    unsafe {
        Some(Slots {
            coordinator: CoordinatorSlots {
                profile: &mut *PROFILE.0.get(),
                device: &mut *DEVICE.0.get(),
                security: &mut *SECURITY.0.get(),
                app: &mut *APP.0.get(),
                green_power: &mut *GREEN_POWER.0.get(),
                port: &mut *PORT.0.get(),
            },
            ncp: &mut *NCP.0.get(),
        })
    }
}

/// The NCP's time base: `esp_timer` (µs since boot), as esp-idf-radio's
/// embassy-time driver.
pub struct Clock;

impl NcpClock for Clock {
    fn now_us() -> u64 {
        super::now_us()
    }
}

/// The radio, already started and checked ([`start_radio`]), and the
/// journals as the coordinator's parts.
struct Parts {
    phy: Option<IdfRadioPhy>,
    ieee: [u8; 8],
}

impl CoordinatorParts for Parts {
    type Mac = Mac;
    type Security = nv::SecurityStore;
    type Children = nv::ChildStore;
    type TrustCenter = nv::TrustCenterStore;
    type ApsTables = PersistentApsTables<nv::ApsTableStore>;
    type GreenPower = nv::GreenPowerStore;
    type Error = String;

    /// The parent MAC on the started radio. It cannot fail after
    /// [`start_radio`]'s checks (its only failure is the EUI-64 read
    /// [`start_radio`] did); should it, the radio is off (dropped with the
    /// PHY), the failure is reported and the thread parks for the rest of
    /// the boot (the trait's contract: `mac` does not return then).
    fn mac(&mut self) -> CoordinatorMac<Mac> {
        let result = match self.phy.take() {
            Some(phy) => phy.into_parent_mac().map_err(|e| format!("parent MAC: {e:?}")),
            None => Err("parent MAC: no radio".to_string()),
        };
        match result {
            Ok(mac) => CoordinatorMac { mac, ieee: self.ieee },
            Err(why) => {
                crate::entropy::ieee802154_stopped();
                super::failed(&why);
                super::report(Err(why));
                loop {
                    std::thread::park();
                }
            }
        }
    }

    fn open_security<'s>(
        &mut self,
        slot: &'s mut MaybeUninit<nv::SecurityStore>,
    ) -> Result<&'s mut nv::SecurityStore, String> {
        Ok(slot.write(nv::security_store()))
    }

    /// Keys and counters of another role's image are never resumed.
    fn check_security(&mut self, security: &mut nv::SecurityStore) -> Result<(), String> {
        security.select_role_tag(ROLE_TAG).map(drop).map_err(|e| format!("security journal role tag: {e:?}"))
    }

    fn open_stores(
        &mut self,
    ) -> CoordinatorStores<
        nv::ChildStore,
        nv::TrustCenterStore,
        PersistentApsTables<nv::ApsTableStore>,
        nv::GreenPowerStore,
    > {
        CoordinatorStores {
            children: nv::child_store(),
            trust_center: nv::trust_center_store(),
            aps_tables: PersistentApsTables::new(nv::aps_table_store()),
            green_power: nv::green_power_store(),
        }
    }
}

/// The radio started and checked, with the factory EUI-64: the RNG passed
/// its start-up test with the RF on (fail closed: a failed test leaves the
/// radio off and no NCP).
fn start_radio() -> Result<(IdfRadioPhy, [u8; 8]), String> {
    let ieee = esp_idf_radio::factory_eui64().map_err(|e| format!("factory EUI-64: {e:?}"))?;
    let phy = crate::entropy::ieee802154_start(|| {
        let phy = IdfRadioPhy::new().map_err(|e| format!("802.15.4 radio did not start: {e:?}"))?;
        match phy.entropy_failure() {
            // Dropped: the radio is off again.
            Some(f) => Err(format!(
                "hardware RNG failed its {} with the RF on (0x{:08x} repeated): no keys, the NCP is not started",
                f.test(),
                f.word()
            )),
            None => Ok(phy),
        }
    })?;
    Ok((phy, ieee))
}

/// The NCP thread ([`super::start`]): sessions until the boot ends. The
/// first one's start is reported to the hub's start (`Err`: the hub runs
/// on the absent-radio stub). A later one that cannot be composed again
/// restarts the chip (the hub's ZRHP host would otherwise wait for an NCP
/// that never comes back).
pub fn run(end: End) {
    super::note_thread();
    if let Err(e) = esp_idf_radio::time_driver::init() {
        let why = format!("embassy-time driver (esp_timer_create): {}", e.0);
        super::failed(&why);
        super::report(Err(why));
        return;
    }
    let mut link = PipeLink::new(end, std::thread::current());
    let Some(mut slots) = slots() else {
        let why = "the NCP's slots are taken".to_string();
        super::failed(&why);
        super::report(Err(why));
        return;
    };
    for number in 1u32.. {
        let started = super::now_us();
        let result = session(&mut slots, &mut link, number);
        super::mark(
            "teardown: port, app with its stores, GP store, security journal, device with MAC and PHY, profile",
        );
        // The radio went with the teardown (or never started).
        crate::entropy::ieee802154_stopped();
        super::session_ended();
        if result.is_ok() && super::probing() {
            radio_cycle();
        }
        match result {
            Ok(why) => info!(
                "ncp: session {number} ended ({why}) after {} s: torn down; composing the next one",
                (super::now_us() - started) / 1_000_000
            ),
            Err(why) if number == 1 => {
                super::failed(&why);
                super::report(Err(why));
                return;
            }
            Err(why) => {
                super::failed(&why);
                super::restart_chip(&format!("the NCP could not be composed again: {why}"));
            }
        }
    }
}

/// The restart probe's isolated radio cycle ([`super::restart_probe`]):
/// an `IdfRadioPhy` started and dropped with nothing composed around it.
fn radio_cycle() {
    match crate::entropy::ieee802154_start(IdfRadioPhy::new) {
        Ok(phy) => {
            super::mark("extra IdfRadioPhy::new (esp_ieee802154_enable, AES KATs, RNG test), nothing composed");
            drop(phy);
            crate::entropy::ieee802154_stopped();
            super::mark("its drop (esp_ieee802154_disable, callbacks unregistered)");
        }
        Err(e) => warn!("ncp: restart probe: the extra radio did not start: {e:?}"),
    }
}

/// One session: start the radio, compose the coordinator in the slots,
/// serve the host until a reset (`Ok(why)`), tear down. `Err`: why it
/// could not start (nothing left built).
fn session(slots: &mut Slots, link: &mut PipeLink, number: u32) -> Result<String, String> {
    if super::take_hang() {
        warn!("ncp: hang test: session {number}'s composition hangs (the reset guard restarts the chip)");
        loop {
            std::thread::park();
        }
    }
    let (phy, ieee) = start_radio()?;
    super::mark("IdfRadioPhy::new for the session (esp_ieee802154_enable, AES KATs, RNG test)");
    let mut parts = Parts { phy: Some(phy), ieee };
    let ncp: &mut MaybeUninit<Ncp<LOG_RECORDS>> = slots.ncp;
    let composed = setup::compose_scoped(&mut slots.coordinator, &mut parts, &CONFIG, Clock::now_ms, async |port| {
        super::mark("composition: profile, device and MAC, journals opened, app, port");
        let mut platform = InProcPlatform { factory_ieee: ieee, base: [0; 3] };
        let identity = NcpIdentity {
            flash_size: flash_size(),
            // A later session: the host asked for it (SYS_RESET, the hub's
            // reset), or the NCP itself (it said so: `EVT_FATAL`).
            reset_reason: if number == 1 { reset_reason() } else { 7 },
            ..NcpIdentity::coordinator(super::FW_VERSION, super::CHIP, super::BOARD, super::PRODUCT)
        };
        let ncp = setup::new_ncp(ncp, identity, session_cookie(), Clock::now_us());
        let stale = link.discard_input();
        if stale > 0 {
            info!("ncp: {stale} B from the host before session {number}, dropped");
        }
        info!(
            "ncp: session {number}: {} {} composed in PSRAM, serving the hub on core {} ({} KiB stack)",
            super::MODEL,
            super::FW_VERSION,
            super::running_core(),
            super::STACK / 1024
        );
        super::session_started();
        super::report(Ok(()));
        super::mark("new_ncp: the dispatcher in its slot; the session serves");
        let stop = NcpLoop::<_, _, _, _, Clock>::new(ncp, link, port, &mut platform, &LOG).run(&mut Hooks).await;
        // Every session end (the hub's reset or a host SYS_RESET) is
        // watched from here: the teardown and the next composition.
        super::session_ending();
        super::mark("the hook's Break: the loop stopped");
        stop
    });
    link::block_on(composed).map_err(|e| format!("NCP composition failed: {e:?}"))
}

/// The NCP loop's platform side. `Break(why)` ends the session.
struct Hooks;

impl<L> NcpHooks<L> for Hooks {
    type Stop = String;

    /// The pipe's bell signals `host_wake` ([`super::link::PipeLink::new`]).
    const HOST_WAKE: bool = true;

    /// The hub's reset ([`super::Control`]).
    fn poll(&mut self, _ncp: &mut L) -> ControlFlow<String> {
        super::count_pass();
        match super::take_reset() {
            Some(why) => ControlFlow::Break(why),
            None => ControlFlow::Continue(()),
        }
    }

    /// `SYS_RESET` (its response is in the pipe), or the NCP's own restart
    /// after its `EVT_FATAL` (mode 0): the session ends. Mode 1
    /// (the ROM loader) has no meaning in process: the same restart.
    async fn request(&mut self, _ncp: &mut L, request: PlatformRequest) -> ControlFlow<String> {
        let PlatformRequest::Reset { mode } = request;
        if mode != 0 {
            warn!("ncp: SYS_RESET mode {mode}: no ROM loader in process, a normal restart");
        }
        ControlFlow::Break(format!("SYS_RESET or a failing stack, mode {mode}"))
    }

    async fn idle(&mut self, max_us: u64) {
        super::count_idle();
        Nap::new(max_us).await
    }
}

/// The NCP's product services: the factory EUI-64, the radio's TX power
/// steps and scales, MAC counters and the stack. No firmware update (no
/// NCP image in process: the NCP is part of the hub image), no IEEE
/// override, no PTA (the S31's Wi-Fi coexistence is ESP-IDF's).
struct InProcPlatform {
    factory_ieee: [u8; 8],
    /// `DIAG_RESET_COUNTERS` baseline of the MAC counters.
    base: [u32; 3],
}

/// The PHY library's TX power table on the ESP32-S31 (`bt_bb_get_tx_pwr_table`,
/// read on the lab board: -24..=21 dBm in 3 dB steps; zigbee-rs
/// `products/esp32-zigbee-ncp/src/radio.rs`). esp-idf-radio maps a setting
/// with the same table but does not export it.
const TX_POWER_RANGE: (i8, i8) = (-24, 21);

/// The output for a requested `dbm`: clamped, rounded down to a 3 dB step.
const fn tx_power_step(dbm: i8) -> i8 {
    let (min, max) = TX_POWER_RANGE;
    if dbm >= max {
        max
    } else if dbm <= min {
        min
    } else {
        min + (dbm - min) / 3 * 3
    }
}

impl InProcPlatform {
    fn mac_counters() -> [u32; 3] {
        let s = esp_idf_radio::radio_stats();
        [s.tx_started, s.tx_timeouts, s.rx_ring_full]
    }
}

impl NcpPlatform for InProcPlatform {
    fn factory_ieee(&self) -> Option<[u8; 8]> {
        Some(self.factory_ieee)
    }

    fn tx_power_step(&self, dbm: i8) -> Option<i8> {
        Some(tx_power_step(dbm))
    }

    /// The inverse of `zigbee_mac::lqi::ed_from_dbm` (-100..=+5 dBm onto
    /// 0..=255), which esp-idf-radio reports ED with.
    fn energy_to_dbm(&self, energy: u8) -> i8 {
        ((energy as i16 * 105 + 127) / 255 - 100) as i8
    }

    /// The inverse of `zigbee_mac::lqi::from_rssi_dbm` (-100..=-20 dBm).
    fn lqi_to_dbm(&self, lqi: u8) -> i8 {
        ((lqi as i16 * 80 + 127) / 255 - 100) as i8
    }

    fn stack_usage(&self) -> Option<StackUsage> {
        Some(super::stack_usage())
    }

    /// The MAC group (bit 1): `mac_tx` (0x0201, transmissions handed to
    /// the driver), `mac_tx_errors` (0x0204, no TX result within the
    /// bound) and `mac_rx_dropped` (0x0209, the receive ring was full).
    /// esp-idf-radio's other counters do not match the spec's
    /// definitions (its TX failures do not tell a missing ACK from a busy
    /// channel), so they are not reported here (the console's `radio` shows
    /// them).
    fn visit_counters(&self, group_mask: u8, sink: &mut dyn FnMut(u16, u32)) {
        if group_mask & 0x02 != 0 {
            let now = Self::mac_counters();
            sink(0x0201, now[0].wrapping_sub(self.base[0]));
            sink(0x0204, now[1].wrapping_sub(self.base[1]));
            sink(0x0209, now[2].wrapping_sub(self.base[2]));
        }
    }

    fn reset_counters(&mut self, group_mask: u8) {
        if group_mask & 0x02 != 0 {
            self.base = Self::mac_counters();
        }
    }
}

/// `EVT_NCP_READY.reset_reason` from the chip's reset cause: 1 power-on, 2
/// software, 3 watchdog, 4 brown-out, 7 the host (here: USB-Serial-JTAG or
/// JTAG), 0 other.
fn reset_reason() -> u8 {
    match unsafe { sys::esp_reset_reason() } {
        sys::esp_reset_reason_t_ESP_RST_POWERON => 1,
        sys::esp_reset_reason_t_ESP_RST_SW => 2,
        sys::esp_reset_reason_t_ESP_RST_INT_WDT
        | sys::esp_reset_reason_t_ESP_RST_TASK_WDT
        | sys::esp_reset_reason_t_ESP_RST_WDT => 3,
        sys::esp_reset_reason_t_ESP_RST_BROWNOUT => 4,
        sys::esp_reset_reason_t_ESP_RST_USB | sys::esp_reset_reason_t_ESP_RST_JTAG => 7,
        _ => 0,
    }
}

/// The fitted flash (0: unknown).
fn flash_size() -> u32 {
    let mut size = 0u32;
    if unsafe { sys::esp_flash_get_size(core::ptr::null_mut(), &mut size) } != sys::ESP_OK {
        warn!("ncp: flash size unknown");
        return 0;
    }
    size
}

/// The session cookie (ZRHP 5.5: random at every start): the hardware RNG
/// with the RF on (the radio runs: the composition started it).
fn session_cookie() -> u32 {
    loop {
        let mut word = [0u8; 4];
        unsafe { sys::esp_fill_random(word.as_mut_ptr().cast(), word.len()) };
        let cookie = u32::from_le_bytes(word);
        if cookie != 0 {
            return cookie;
        }
        error!("ncp: the RNG gave a zero session cookie; drawing again");
    }
}
