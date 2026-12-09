//! The rs-matter data model of the bridge: the root endpoint (the
//! stack's), the Aggregator (endpoint 1) and the bridged endpoints of
//! [`Bridge`], built anew whenever devices come or go (a dynamic node:
//! [`Meta`]). One handler per cluster serves every endpoint with that
//! cluster, reading the values [`Bridge`] keeps; a background task (the
//! [`Pump`]) feeds the hub's API frames to the bridge and turns what
//! changed into subscription reports and events.
//!
//! Single-threaded, as rs-matter is (its `Dataver`s are not `Sync`): all
//! of it runs on the Matter thread. The hub's API frames arrive from the
//! app thread through [`Link`].

use core::cell::{Cell, RefCell};
use core::pin::pin;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use embassy_futures::select::select;
use embassy_time::{Duration, Timer};
use log::{info, warn};

use rs_matter::Matter;
use rs_matter::dm::EVENT_DATA_TAG;
use rs_matter::dm::clusters::decl::{
    air_quality as aq, boolean_state as bst, bridged_device_basic_information as bdbi,
    carbon_dioxide_concentration_measurement as co2m,
    carbon_monoxide_concentration_measurement as com, color_control as cc, descriptor as desc,
    door_lock as dl, electrical_energy_measurement as eem, electrical_power_measurement as epm,
    fan_control as fc, fixed_label as fl, formaldehyde_concentration_measurement as hchom, globals,
    illuminance_measurement as ill, level_control as lc,
    nitrogen_dioxide_concentration_measurement as no2m, occupancy_sensing as occ, on_off as oo,
    ozone_concentration_measurement as o3m, pm_1_concentration_measurement as pm1m,
    pm_10_concentration_measurement as pm10m, pm_25_concentration_measurement as pm25m,
    power_source as ps, power_topology as pt, pressure_measurement as prm,
    radon_concentration_measurement as rnm, relative_humidity_measurement as rhm,
    smoke_co_alarm as sca, switch as sw, temperature_measurement as tm, thermostat as ts,
    total_volatile_organic_compounds_concentration_measurement as tvocm,
    valve_configuration_and_control as vcc, window_covering as wc,
};
use rs_matter::dm::endpoints::{self, ROOT_ENDPOINT_ID};
use rs_matter::dm::networks::eth::EthNetwork;
use rs_matter::dm::{
    ArrayAttributeRead, Async, Cluster, Dataver, DeviceType, EmptyHandler, Endpoint,
    HandlerContext, InvokeContext, Metadata, Node, ReadContext, WriteContext,
};
use rs_matter::error::{Error, ErrorCode};
use rs_matter::im::{ClusterId, EndptId, EventPriority};
use rs_matter::stack::MatterStack;
use rs_matter::tlv::{Nullable, TLVBuilderParent, ToTLVArrayBuilder, ToTLVBuilder, Utf8StrBuilder};
use rs_matter::utils::sync::Notification;
use rs_matter::utils::sync::blocking::raw::StdRawMutex;
use rs_matter::with;

use crate::bridge::{Bridge, Change, Cmd, CmdError, Ep, Vals};
use crate::convert::clip;
use crate::map::{Gas, NS_SWITCHES, button_label, button_tag, cluster as cl};

/// The Aggregator's endpoint.
pub const AGGREGATOR_EP: EndptId = 1;

/// Hub API frames waiting for the bridge (more: the session is dropped
/// and opened again, its snapshot replaces the model).
pub const INBOX_MAX: usize = 256;

/// What the app thread hands the Matter thread.
#[derive(Debug)]
pub enum In {
    /// A frame of API session `epoch`.
    Api(u32, String),
}

/// The bridge's state as `matter/status` shows it (written by the Matter
/// thread).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    /// `disabled`, `starting`, `commissionable`, `commissioned`, `failed`.
    pub state: &'static str,
    pub fabrics: usize,
    pub devices: usize,
    pub endpoints: usize,
    pub commands: u32,
    pub command_errors: u32,
    pub reports: u32,
    pub api_resyncs: u32,
    pub last_error: Option<String>,
    /// The Matter thread's least free stack so far, bytes.
    pub stack_min_free: Option<usize>,
}

/// The link between the app thread (API frames, `matter/*` requests) and
/// the Matter thread. `Sync`.
#[derive(Default)]
pub struct Link {
    q: Mutex<VecDeque<In>>,
    lost: AtomicBool,
    wake: Notification<StdRawMutex>,
    /// What `matter/status` shows.
    pub status: Mutex<Status>,
    /// `matter/commissioning/open`: the basic commissioning window.
    pub open_window: AtomicBool,
    /// `matter/reset`: the Matter side's factory reset.
    pub reset: AtomicBool,
    /// Signalled with either.
    pub ctl: Notification<StdRawMutex>,
}

impl Link {
    /// A frame of session `epoch`; `false` when the inbox is full (the
    /// session is lost then).
    pub fn push(&self, epoch: u32, text: String) -> bool {
        let mut q = self.q.lock().unwrap();
        if q.len() >= INBOX_MAX {
            self.lost.store(true, Ordering::SeqCst);
            drop(q);
            self.wake.notify();
            return false;
        }
        q.push_back(In::Api(epoch, text));
        drop(q);
        self.wake.notify();
        true
    }

    /// Whether the session lost frames.
    pub fn lost(&self) -> bool {
        self.lost.load(Ordering::SeqCst)
    }

    fn drain(&self) -> VecDeque<In> {
        std::mem::take(&mut *self.q.lock().unwrap())
    }

    /// Asks the Matter thread for `open_window` or `reset`.
    pub fn kick(&self) {
        self.ctl.notify();
    }

    /// Waits for [`Self::kick`].
    pub async fn kicked(&self) {
        self.ctl.wait().await
    }
}

/// What the bridge needs from the hub: its API session and the endpoint
/// map's storage.
pub trait HubSide {
    /// Opens a new trusted API session whose frames go to
    /// [`Link::push`] with `epoch`; the previous one is closed.
    fn open(&mut self, epoch: u32);
    /// Sends a request on the session; `false`: no room (the bridge
    /// resynchronises).
    fn send(&mut self, text: String) -> bool;
    /// The stored endpoint map.
    fn load_map(&mut self) -> Option<String>;
    /// Stores the endpoint map.
    fn save_map(&mut self, text: &str);
    /// The calling thread's least free stack so far.
    fn stack_free(&self) -> Option<usize> {
        None
    }
    /// The bridge's clock, ms (`None`: since the start; tests set theirs).
    fn now_ms(&self) -> Option<u64> {
        None
    }
}

/// One `Dataver` per cluster, shared by its endpoints: a version that
/// changes whenever any of them changes is still a valid one.
struct Datavers {
    desc: Dataver,
    bdbi: Dataver,
    on_off: Dataver,
    level: Dataver,
    color: Dataver,
    temp: Dataver,
    hum: Dataver,
    lux: Dataver,
    press: Dataver,
    occ: Dataver,
    bstate: Dataver,
    power: Dataver,
    cover: Dataver,
    thermo: Dataver,
    lock: Dataver,
    fan: Dataver,
    valve: Dataver,
    epm: Dataver,
    eem: Dataver,
    topo: Dataver,
    aq: Dataver,
    gas: [Dataver; 10],
    alarm: Dataver,
    switch: Dataver,
    label: Dataver,
}

impl Datavers {
    fn new(seed: u32) -> Self {
        let d = |i: u32| Dataver::new(seed.wrapping_add(i.wrapping_mul(0x9E37_79B9)));
        Self {
            desc: d(1),
            bdbi: d(2),
            on_off: d(3),
            level: d(4),
            color: d(5),
            temp: d(6),
            hum: d(7),
            lux: d(8),
            press: d(9),
            occ: d(10),
            bstate: d(11),
            power: d(12),
            cover: d(13),
            thermo: d(14),
            lock: d(15),
            fan: d(16),
            valve: d(17),
            epm: d(18),
            eem: d(19),
            topo: d(20),
            aq: d(21),
            gas: core::array::from_fn(|i| d(22 + i as u32)),
            alarm: d(32),
            switch: d(33),
            label: d(34),
        }
    }

    fn of(&self, cluster: u32) -> Option<&Dataver> {
        Some(match cluster {
            cl::DESCRIPTOR => &self.desc,
            cl::BRIDGED_DEVICE_BASIC_INFORMATION => &self.bdbi,
            cl::ON_OFF => &self.on_off,
            cl::LEVEL_CONTROL => &self.level,
            cl::COLOR_CONTROL => &self.color,
            cl::TEMPERATURE => &self.temp,
            cl::HUMIDITY => &self.hum,
            cl::ILLUMINANCE => &self.lux,
            cl::PRESSURE => &self.press,
            cl::OCCUPANCY => &self.occ,
            cl::BOOLEAN_STATE => &self.bstate,
            cl::POWER_SOURCE => &self.power,
            cl::WINDOW_COVERING => &self.cover,
            cl::THERMOSTAT => &self.thermo,
            cl::DOOR_LOCK => &self.lock,
            cl::FAN_CONTROL => &self.fan,
            cl::VALVE => &self.valve,
            cl::ELECTRICAL_POWER => &self.epm,
            cl::ELECTRICAL_ENERGY => &self.eem,
            cl::POWER_TOPOLOGY => &self.topo,
            cl::AIR_QUALITY => &self.aq,
            cl::SMOKE_CO_ALARM => &self.alarm,
            cl::SWITCH => &self.switch,
            cl::FIXED_LABEL => &self.label,
            c => &self.gas[Gas::of_cluster(c)?.index()],
        })
    }
}

/// The node's endpoints as last built (an `Arc`: [`Metadata::access`]
/// takes a copy, so handlers that read metadata never nest a borrow).
type Endpoints = Arc<[Endpoint<'static>]>;

/// The bridge's data model state, on the Matter thread.
pub struct Dm<H> {
    bridge: RefCell<Bridge>,
    meta: RefCell<Endpoints>,
    dv: Datavers,
    intern: RefCell<Intern>,
    link: Arc<Link>,
    hub: RefCell<H>,
    epoch: Cell<u32>,
    resyncs: Cell<u32>,
    t0: Instant,
}

/// The stack type: the bridge runs over a network Matter does not manage
/// (the hub's Wi-Fi), as an Ethernet node does.
pub type Stack<'a, const B: usize> = MatterStack<'a, B, EthNetwork<'static>>;

const ROOT: Endpoint<'static> = Stack::<0>::eth_root_endpoint();

const AGGREGATOR_DT: &[DeviceType] = &[DeviceType {
    dtype: crate::map::device_type::AGGREGATOR.0,
    drev: crate::map::device_type::AGGREGATOR.1,
}];

const AGGREGATOR: Endpoint<'static> = Endpoint::new(AGGREGATOR_EP, AGGREGATOR_DT, &[DESC_CLUSTER]);

impl<H: HubSide> Dm<H> {
    /// The state for `link`, `hub`; `seed` randomises the data versions.
    pub fn new(link: Arc<Link>, mut hub: H, seed: u32) -> Self {
        let map = hub
            .load_map()
            .map(|t| crate::epmap::EpMap::parse(&t))
            .unwrap_or_default();
        let dm = Self {
            bridge: RefCell::new(Bridge::new(map)),
            meta: RefCell::new(Arc::from([ROOT, AGGREGATOR])),
            dv: Datavers::new(seed),
            intern: RefCell::new(Intern::default()),
            link,
            hub: RefCell::new(hub),
            epoch: Cell::new(0),
            resyncs: Cell::new(0),
            t0: Instant::now(),
        };
        dm.open_api();
        dm
    }

    fn open_api(&self) {
        let e = self.epoch.get().wrapping_add(1);
        self.epoch.set(e);
        self.link.lost.store(false, Ordering::SeqCst);
        self.link.drain();
        self.bridge.borrow_mut().api_reset();
        self.hub.borrow_mut().open(e);
    }

    /// The Matter side was reset: every endpoint is new.
    pub fn reset(&self) {
        let mut b = self.bridge.borrow_mut();
        b.reset_endpoints();
        self.hub.borrow_mut().save_map(&b.map_mut().to_text());
        b.map_mut().saved();
    }

    /// The data model of `matter`'s node: metadata and handlers, for the
    /// stack's `run*`.
    pub fn data_model<'a>(
        &'a self,
        matter: &'a Matter<'a>,
        rand: impl rand_core::Rng + 'a,
    ) -> impl rs_matter::dm::DataModel + 'a {
        let h = Handlers(self);
        (
            Meta(self),
            EmptyHandler
                .chain(
                    |e, _| e == ROOT_ENDPOINT_ID,
                    Async(endpoints::root_handler(matter, &(), rand)),
                )
                .chain(
                    |e, c| e >= AGGREGATOR_EP && c == cl::DESCRIPTOR,
                    Async(desc::HandlerAdaptor(h)),
                )
                .chain(
                    |e, c| e > AGGREGATOR_EP && c == cl::BRIDGED_DEVICE_BASIC_INFORMATION,
                    Async(bdbi::HandlerAdaptor(h)),
                )
                .chain(
                    |e, c| e > AGGREGATOR_EP && c == cl::ON_OFF,
                    Async(oo::HandlerAdaptor(h)),
                )
                .chain(
                    |e, c| e > AGGREGATOR_EP && c == cl::LEVEL_CONTROL,
                    Async(lc::HandlerAdaptor(h)),
                )
                .chain(
                    |e, c| e > AGGREGATOR_EP && c == cl::COLOR_CONTROL,
                    Async(cc::HandlerAdaptor(h)),
                )
                .chain(
                    |e, c| e > AGGREGATOR_EP && c == cl::TEMPERATURE,
                    Async(tm::HandlerAdaptor(h)),
                )
                .chain(
                    |e, c| e > AGGREGATOR_EP && c == cl::HUMIDITY,
                    Async(rhm::HandlerAdaptor(h)),
                )
                .chain(
                    |e, c| e > AGGREGATOR_EP && c == cl::ILLUMINANCE,
                    Async(ill::HandlerAdaptor(h)),
                )
                .chain(
                    |e, c| e > AGGREGATOR_EP && c == cl::PRESSURE,
                    Async(prm::HandlerAdaptor(h)),
                )
                .chain(
                    |e, c| e > AGGREGATOR_EP && c == cl::OCCUPANCY,
                    Async(occ::HandlerAdaptor(h)),
                )
                .chain(
                    |e, c| e > AGGREGATOR_EP && c == cl::BOOLEAN_STATE,
                    Async(bst::HandlerAdaptor(h)),
                )
                .chain(
                    |e, c| e > AGGREGATOR_EP && c == cl::POWER_SOURCE,
                    Async(ps::HandlerAdaptor(h)),
                )
                .chain(
                    |e, c| e > AGGREGATOR_EP && c == cl::WINDOW_COVERING,
                    Async(wc::HandlerAdaptor(h)),
                )
                .chain(
                    |e, c| e > AGGREGATOR_EP && c == cl::THERMOSTAT,
                    Async(ts::HandlerAdaptor(h)),
                )
                .chain(
                    |e, c| e > AGGREGATOR_EP && c == cl::DOOR_LOCK,
                    Async(dl::HandlerAdaptor(h)),
                )
                .chain(
                    |e, c| e > AGGREGATOR_EP && c == cl::FAN_CONTROL,
                    Async(fc::HandlerAdaptor(h)),
                )
                .chain(
                    |e, c| e > AGGREGATOR_EP && c == cl::VALVE,
                    Async(vcc::HandlerAdaptor(h)),
                )
                .chain(
                    |e, c| e > AGGREGATOR_EP && c == cl::ELECTRICAL_POWER,
                    Async(epm::HandlerAdaptor(h)),
                )
                .chain(
                    |e, c| e > AGGREGATOR_EP && c == cl::ELECTRICAL_ENERGY,
                    Async(eem::HandlerAdaptor(h)),
                )
                .chain(
                    |e, c| e > AGGREGATOR_EP && c == cl::POWER_TOPOLOGY,
                    Async(pt::HandlerAdaptor(h)),
                )
                .chain(
                    |e, c| e > AGGREGATOR_EP && c == cl::AIR_QUALITY,
                    Async(aq::HandlerAdaptor(h)),
                )
                .chain(
                    |e, c| e > AGGREGATOR_EP && c == cl::CO2,
                    Async(co2m::HandlerAdaptor(h)),
                )
                .chain(
                    |e, c| e > AGGREGATOR_EP && c == cl::CO,
                    Async(com::HandlerAdaptor(h)),
                )
                .chain(
                    |e, c| e > AGGREGATOR_EP && c == cl::NO2,
                    Async(no2m::HandlerAdaptor(h)),
                )
                .chain(
                    |e, c| e > AGGREGATOR_EP && c == cl::OZONE,
                    Async(o3m::HandlerAdaptor(h)),
                )
                .chain(
                    |e, c| e > AGGREGATOR_EP && c == cl::PM1,
                    Async(pm1m::HandlerAdaptor(h)),
                )
                .chain(
                    |e, c| e > AGGREGATOR_EP && c == cl::PM25,
                    Async(pm25m::HandlerAdaptor(h)),
                )
                .chain(
                    |e, c| e > AGGREGATOR_EP && c == cl::PM10,
                    Async(pm10m::HandlerAdaptor(h)),
                )
                .chain(
                    |e, c| e > AGGREGATOR_EP && c == cl::TVOC,
                    Async(tvocm::HandlerAdaptor(h)),
                )
                .chain(
                    |e, c| e > AGGREGATOR_EP && c == cl::FORMALDEHYDE,
                    Async(hchom::HandlerAdaptor(h)),
                )
                .chain(
                    |e, c| e > AGGREGATOR_EP && c == cl::RADON,
                    Async(rnm::HandlerAdaptor(h)),
                )
                .chain(
                    |e, c| e > AGGREGATOR_EP && c == cl::SMOKE_CO_ALARM,
                    Async(sca::HandlerAdaptor(h)),
                )
                .chain(
                    |e, c| e > AGGREGATOR_EP && c == cl::SWITCH,
                    Async(sw::HandlerAdaptor(h)),
                )
                .chain(
                    |e, c| e > AGGREGATOR_EP && c == cl::FIXED_LABEL,
                    Async(fl::HandlerAdaptor(h)),
                )
                // Never matched: its `run` is the pump.
                .chain(|_, _| false, Async(Pump(self, matter))),
        )
    }

    fn with_ep<R>(&self, ep: EndptId, f: impl FnOnce(&Ep) -> R) -> Result<R, Error> {
        let b = self.bridge.borrow();
        b.ep(ep)
            .map(f)
            .ok_or_else(|| ErrorCode::EndpointNotFound.into())
    }

    fn command(&self, ep: EndptId, cmd: Cmd) -> Result<(), Error> {
        let r = self.bridge.borrow_mut().command(ep, cmd);
        // The request now, the changes with the pump's next turn.
        self.flush_api();
        self.link.wake.notify();
        match r {
            Ok(()) => Ok(()),
            Err(CmdError::NotFound) => Err(ErrorCode::CommandNotFound.into()),
            Err(CmdError::Invalid) => Err(ErrorCode::ConstraintError.into()),
            // A device that does not answer: Matter's FAILURE.
            Err(CmdError::Unreachable) => Err(ErrorCode::Failure.into()),
        }
    }

    fn flush_api(&self) {
        let reqs = self.bridge.borrow_mut().take_api();
        for r in reqs {
            if !self.hub.borrow_mut().send(r) {
                warn!("matter: the hub API had no room for a request; resynchronising");
                self.resyncs.set(self.resyncs.get() + 1);
                self.open_api();
                return;
            }
        }
    }

    /// The frames waiting from the hub, now: the bridge's model and
    /// endpoints follow them (the endpoint map is stored when it changed,
    /// the bridge's requests go out). What changed, for [`Self::publish`].
    /// The pump does this every turn.
    pub fn ingest(&self) -> Vec<Change> {
        if self.link.lost() {
            warn!("matter: the bridge fell behind the hub API; resynchronising");
            self.resyncs.set(self.resyncs.get() + 1);
            self.open_api();
        }
        let epoch = self.epoch.get();
        let changes = {
            let mut b = self.bridge.borrow_mut();
            for i in self.link.drain() {
                match i {
                    In::Api(e, t) if e == epoch => b.on_api(&t),
                    In::Api(..) => {}
                }
            }
            let now = self
                .hub
                .borrow()
                .now_ms()
                .unwrap_or_else(|| self.t0.elapsed().as_millis() as u64);
            b.tick(now);
            if b.map_mut().dirty() {
                self.hub.borrow_mut().save_map(&b.map_mut().to_text());
                b.map_mut().saved();
            }
            b.take_changes()
        };
        self.flush_api();
        changes
    }

    /// One turn of the pump: frames in, changes out.
    fn turn(&self, ctx: &impl HandlerContext, matter: &Matter<'_>) {
        let changes = self.ingest();
        self.publish(changes, ctx);
        self.update_status(matter);
    }

    /// Reports `changes` to subscribers (and the events they make).
    fn publish(&self, changes: Vec<Change>, ctx: &impl HandlerContext) {
        let mut structure = false;
        for c in changes {
            match c {
                Change::Attr { ep, cluster, attr } => {
                    if let Some(dv) = self.dv.of(cluster) {
                        dv.changed();
                    }
                    ctx.notify_attr_changed(ep, cluster, attr);
                }
                Change::Reachable { ep, reachable } => {
                    let r = ctx.emit_event(
                        ep,
                        cl::BRIDGED_DEVICE_BASIC_INFORMATION,
                        bdbi::EventId::ReachableChanged as _,
                        EventPriority::Info,
                        |tw| {
                            bdbi::ReachableChangedBuilder::new(tw, &EVENT_DATA_TAG)?
                                .reachable_new_value(reachable)?
                                .end()
                                .map(|_| ())
                        },
                    );
                    if let Err(e) = r {
                        warn!("matter: ReachableChanged on {ep}: {e:?}");
                    }
                }
                Change::Structure => structure = true,
                Change::Press { ep } => {
                    // A momentary press: InitialPress, then ShortRelease.
                    let r = ctx
                        .emit_event(
                            ep,
                            cl::SWITCH,
                            sw::EventId::InitialPress as _,
                            EventPriority::Info,
                            |tw| {
                                sw::InitialPressBuilder::new(tw, &EVENT_DATA_TAG)?
                                    .new_position(1)?
                                    .end()
                                    .map(|_| ())
                            },
                        )
                        .and_then(|_| {
                            ctx.emit_event(
                                ep,
                                cl::SWITCH,
                                sw::EventId::ShortRelease as _,
                                EventPriority::Info,
                                |tw| {
                                    sw::ShortReleaseBuilder::new(tw, &EVENT_DATA_TAG)?
                                        .previous_position(1)?
                                        .end()
                                        .map(|_| ())
                                },
                            )
                        });
                    if let Err(e) = r {
                        warn!("matter: a press on {ep}: {e:?}");
                    }
                }
            }
        }
        if structure {
            let (old, new) = self.rebuild();
            for ep in [ROOT_ENDPOINT_ID, AGGREGATOR_EP] {
                ctx.notify_attr_changed(ep, cl::DESCRIPTOR, crate::bridge::attr::PARTS_LIST);
            }
            for ep in new.iter().filter(|e| !old.contains(e)) {
                ctx.notify_endpoint_changed(*ep);
            }
        }
    }

    /// The node's endpoints anew from the bridge's: the IDs before and
    /// after.
    pub fn rebuild(&self) -> (Vec<EndptId>, Vec<EndptId>) {
        let old: Vec<EndptId> = self.meta.borrow().iter().map(|e| e.id).collect();
        let mut eps = vec![ROOT, AGGREGATOR];
        {
            let b = self.bridge.borrow();
            let mut intern = self.intern.borrow_mut();
            for e in b.endpoints().values() {
                eps.push(Endpoint::new(
                    e.id,
                    intern.device_types(&e.device_types()),
                    intern.clusters(e),
                ));
            }
        }
        let new: Vec<EndptId> = eps.iter().map(|e| e.id).collect();
        *self.meta.borrow_mut() = Arc::from(eps);
        self.dv.desc.changed();
        let b = self.bridge.borrow();
        info!(
            "matter: node rebuilt: {} bridged endpoints of {} devices ({} new, {} gone)",
            b.endpoints().len(),
            b.devices(),
            new.iter().filter(|e| !old.contains(e)).count(),
            old.iter().filter(|e| !new.contains(e)).count()
        );
        (old, new)
    }

    /// The node's endpoints as the data model serves them.
    pub fn node_endpoints(&self) -> Vec<(EndptId, Vec<u16>, Vec<u32>)> {
        self.meta
            .borrow()
            .iter()
            .map(|e| {
                (
                    e.id,
                    e.device_types.iter().map(|d| d.dtype).collect(),
                    e.clusters.iter().map(|c| c.id).collect(),
                )
            })
            .collect()
    }

    fn update_status(&self, matter: &Matter<'_>) {
        let fabrics = matter.with_state(|s| s.fabrics.iter().count());
        let b = self.bridge.borrow();
        let mut st = self.link.status.lock().unwrap();
        st.state = if fabrics > 0 {
            "commissioned"
        } else {
            "commissionable"
        };
        st.fabrics = fabrics;
        st.devices = b.devices();
        st.endpoints = b.endpoints().len();
        st.commands = b.stats.commands;
        st.command_errors = b.stats.command_errors;
        st.reports = b.stats.reports;
        st.api_resyncs = self.resyncs.get();
        st.stack_min_free = self.hub.borrow().stack_free();
    }

    async fn pump(&self, ctx: impl HandlerContext, matter: &Matter<'_>) -> Result<(), Error> {
        loop {
            self.turn(&ctx, matter);
            let wait = pin!(self.link.wake.wait());
            let tick = pin!(Timer::after(Duration::from_secs(1)));
            select(wait, tick).await;
        }
    }
}

/// Device types and cluster lists live as long as the program: one copy
/// of each combination (few: the bridge has a handful of shapes).
#[derive(Default)]
struct Intern {
    dts: Vec<DeviceTypes>,
    cls: Vec<Clusters>,
}

/// Device types (type, revision) and their interned list.
type DeviceTypes = (Vec<(u16, u16)>, &'static [DeviceType]);
/// Cluster IDs with their variants ([`crate::map::Group::variant`]), and
/// their interned list.
type Clusters = (Vec<(u32, u8)>, &'static [Cluster<'static>]);

impl Intern {
    fn device_types(&mut self, v: &[(u16, u16)]) -> &'static [DeviceType] {
        if let Some((_, s)) = self.dts.iter().find(|(k, _)| k == v) {
            return s;
        }
        let s: &'static [DeviceType] = Box::leak(
            v.iter()
                .map(|&(dtype, drev)| DeviceType { dtype, drev })
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        );
        self.dts.push((v.to_vec(), s));
        s
    }

    fn clusters(&mut self, e: &Ep) -> &'static [Cluster<'static>] {
        // A button's Descriptor has a TagList (variant 1).
        let ids: Vec<(u32, u8)> = e
            .clusters()
            .into_iter()
            .map(|c| match c {
                cl::DESCRIPTOR => (c, u8::from(e.label.is_some())),
                _ => (c, e.group.variant(c)),
            })
            .collect();
        if let Some((_, s)) = self.cls.iter().find(|(k, _)| *k == ids) {
            return s;
        }
        let s: &'static [Cluster<'static>] = Box::leak(
            ids.iter()
                .filter_map(|&(id, v)| cluster_def(id, v))
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        );
        self.cls.push((ids, s));
        s
    }
}

const DESC_CLUSTER: Cluster<'static> = desc::FULL_CLUSTER
    .with_attrs(with!(required))
    .with_cmds(with!());

/// A Generic Switch endpoint's Descriptor: its siblings of the same device
/// type need distinct TagLists (Matter Core 9.5).
const DESC_TAG_CLUSTER: Cluster<'static> = desc::FULL_CLUSTER
    .with_features(desc::Feature::TAG_LIST.bits())
    .with_attrs(with!(required; desc::AttributeId::TagList))
    .with_cmds(with!());

/// A button's name: Home Assistant appends `ha_entitylabel`'s value to
/// the entity's name when the device's vendor and product are the test
/// ones (0xFFF1/0x8001): for a bridged device, those of its Bridged Device
/// Basic Information (see [`BDBI_CLUSTER`]).
const LABEL_CLUSTER: Cluster<'static> = fl::FULL_CLUSTER
    .with_attrs(with!(required))
    .with_cmds(with!());

/// The FixedLabel entry naming a button.
const LABEL_KEY: &str = "ha_entitylabel";

/// VendorID and ProductID are the bridge's own (test) ones: a Zigbee
/// device has no Matter vendor, and Home Assistant reads a bridged
/// device's labels by them (its buttons' names, [`LABEL_CLUSTER`]).
const BDBI_CLUSTER: Cluster<'static> = bdbi::FULL_CLUSTER
    .with_features(0)
    .with_attrs(with!(
        required;
        bdbi::AttributeId::VendorName
            | bdbi::AttributeId::VendorID
            | bdbi::AttributeId::ProductName
            | bdbi::AttributeId::ProductID
            | bdbi::AttributeId::NodeLabel
            | bdbi::AttributeId::SoftwareVersionString
            | bdbi::AttributeId::SerialNumber
            | bdbi::AttributeId::UniqueID
    ))
    .with_cmds(with!());

const ON_OFF_CLUSTER: Cluster<'static> = oo::FULL_CLUSTER
    .with_revision(6)
    .with_features(oo::Feature::LIGHTING.bits())
    .with_attrs(with!(
        required;
        oo::AttributeId::OnOff
            | oo::AttributeId::GlobalSceneControl
            | oo::AttributeId::OnTime
            | oo::AttributeId::OffWaitTime
            | oo::AttributeId::StartUpOnOff
    ))
    .with_cmds(with!(
        oo::CommandId::Off
            | oo::CommandId::On
            | oo::CommandId::Toggle
            | oo::CommandId::OffWithEffect
            | oo::CommandId::OnWithRecallGlobalScene
            | oo::CommandId::OnWithTimedOff
    ));

const LEVEL_CLUSTER: Cluster<'static> = lc::FULL_CLUSTER
    .with_features(lc::Feature::ON_OFF.bits() | lc::Feature::LIGHTING.bits())
    .with_attrs(with!(
        required;
        lc::AttributeId::CurrentLevel
            | lc::AttributeId::RemainingTime
            | lc::AttributeId::MinLevel
            | lc::AttributeId::MaxLevel
            | lc::AttributeId::Options
            | lc::AttributeId::OnLevel
            | lc::AttributeId::StartUpCurrentLevel
    ))
    .with_cmds(with!(
        lc::CommandId::MoveToLevel
            | lc::CommandId::Move
            | lc::CommandId::Step
            | lc::CommandId::Stop
            | lc::CommandId::MoveToLevelWithOnOff
            | lc::CommandId::MoveWithOnOff
            | lc::CommandId::StepWithOnOff
            | lc::CommandId::StopWithOnOff
    ));

const COLOR_CT: Cluster<'static> = cc::FULL_CLUSTER
    .with_features(cc::Feature::COLOR_TEMPERATURE.bits())
    .with_attrs(with!(
        required;
        cc::AttributeId::RemainingTime
            | cc::AttributeId::ColorTemperatureMireds
            | cc::AttributeId::ColorMode
            | cc::AttributeId::Options
            | cc::AttributeId::NumberOfPrimaries
            | cc::AttributeId::EnhancedColorMode
            | cc::AttributeId::ColorCapabilities
            | cc::AttributeId::ColorTempPhysicalMinMireds
            | cc::AttributeId::ColorTempPhysicalMaxMireds
            | cc::AttributeId::CoupleColorTempToLevelMinMireds
            | cc::AttributeId::StartUpColorTemperatureMireds
    ))
    .with_cmds(with!(
        cc::CommandId::MoveToColorTemperature
            | cc::CommandId::MoveColorTemperature
            | cc::CommandId::StepColorTemperature
            | cc::CommandId::StopMoveStep
    ));

const COLOR_XY: Cluster<'static> = cc::FULL_CLUSTER
    .with_features(cc::Feature::XY.bits())
    .with_attrs(with!(
        required;
        cc::AttributeId::RemainingTime
            | cc::AttributeId::CurrentX
            | cc::AttributeId::CurrentY
            | cc::AttributeId::ColorMode
            | cc::AttributeId::Options
            | cc::AttributeId::NumberOfPrimaries
            | cc::AttributeId::EnhancedColorMode
            | cc::AttributeId::ColorCapabilities
    ))
    .with_cmds(with!(
        cc::CommandId::MoveToColor
            | cc::CommandId::MoveColor
            | cc::CommandId::StepColor
            | cc::CommandId::StopMoveStep
    ));

const COLOR_CT_XY: Cluster<'static> = cc::FULL_CLUSTER
    .with_features(cc::Feature::COLOR_TEMPERATURE.bits() | cc::Feature::XY.bits())
    .with_attrs(with!(
        required;
        cc::AttributeId::RemainingTime
            | cc::AttributeId::CurrentX
            | cc::AttributeId::CurrentY
            | cc::AttributeId::ColorTemperatureMireds
            | cc::AttributeId::ColorMode
            | cc::AttributeId::Options
            | cc::AttributeId::NumberOfPrimaries
            | cc::AttributeId::EnhancedColorMode
            | cc::AttributeId::ColorCapabilities
            | cc::AttributeId::ColorTempPhysicalMinMireds
            | cc::AttributeId::ColorTempPhysicalMaxMireds
            | cc::AttributeId::CoupleColorTempToLevelMinMireds
            | cc::AttributeId::StartUpColorTemperatureMireds
    ))
    .with_cmds(with!(
        cc::CommandId::MoveToColor
            | cc::CommandId::MoveColor
            | cc::CommandId::StepColor
            | cc::CommandId::MoveToColorTemperature
            | cc::CommandId::MoveColorTemperature
            | cc::CommandId::StepColorTemperature
            | cc::CommandId::StopMoveStep
    ));

const TEMP_CLUSTER: Cluster<'static> = tm::FULL_CLUSTER
    .with_attrs(with!(required))
    .with_cmds(with!());
const HUM_CLUSTER: Cluster<'static> = rhm::FULL_CLUSTER
    .with_attrs(with!(required))
    .with_cmds(with!());
const LUX_CLUSTER: Cluster<'static> = ill::FULL_CLUSTER
    .with_attrs(with!(required))
    .with_cmds(with!());
const PRESS_CLUSTER: Cluster<'static> = prm::FULL_CLUSTER
    .with_features(0)
    .with_attrs(with!(required))
    .with_cmds(with!());
const OCC_CLUSTER: Cluster<'static> = occ::FULL_CLUSTER
    .with_features(occ::Feature::PASSIVE_INFRARED.bits())
    .with_attrs(with!(required))
    .with_cmds(with!());
const BSTATE_CLUSTER: Cluster<'static> = bst::FULL_CLUSTER
    .with_attrs(with!(required))
    .with_cmds(with!());
const POWER_CLUSTER: Cluster<'static> = ps::FULL_CLUSTER
    .with_features(ps::Feature::BATTERY.bits() | ps::Feature::REPLACEABLE.bits())
    .with_attrs(with!(
        required;
        ps::AttributeId::Status
            | ps::AttributeId::Order
            | ps::AttributeId::Description
            | ps::AttributeId::BatPercentRemaining
            | ps::AttributeId::BatChargeLevel
            | ps::AttributeId::BatReplacementNeeded
            | ps::AttributeId::BatReplaceability
            | ps::AttributeId::BatReplacementDescription
            | ps::AttributeId::BatQuantity
            | ps::AttributeId::EndpointList
    ))
    .with_cmds(with!());

/// The metadata of cluster `id` in its variant ([`crate::map::Group::variant`]).
fn cluster_def(id: u32, v: u8) -> Option<Cluster<'static>> {
    let color = v;
    Some(match id {
        cl::DESCRIPTOR if v == 1 => DESC_TAG_CLUSTER,
        cl::DESCRIPTOR => DESC_CLUSTER,
        cl::FIXED_LABEL => LABEL_CLUSTER,
        cl::BRIDGED_DEVICE_BASIC_INFORMATION => BDBI_CLUSTER,
        cl::ON_OFF => ON_OFF_CLUSTER,
        cl::LEVEL_CONTROL => LEVEL_CLUSTER,
        cl::COLOR_CONTROL => match color {
            1 => COLOR_CT,
            2 => COLOR_XY,
            _ => COLOR_CT_XY,
        },
        cl::TEMPERATURE => TEMP_CLUSTER,
        cl::HUMIDITY => HUM_CLUSTER,
        cl::ILLUMINANCE => LUX_CLUSTER,
        cl::PRESSURE => PRESS_CLUSTER,
        cl::OCCUPANCY => OCC_CLUSTER,
        cl::BOOLEAN_STATE => BSTATE_CLUSTER,
        cl::POWER_SOURCE => POWER_CLUSTER,
        cl::WINDOW_COVERING => match v {
            0 => WC_OPEN_CLOSE,
            1 => WC_LIFT,
            2 => WC_TILT,
            _ => WC_LIFT_TILT,
        },
        cl::THERMOSTAT => match v {
            2 => THERMO_COOL,
            3 => THERMO_HEAT_COOL,
            _ => THERMO_HEAT,
        },
        cl::DOOR_LOCK => LOCK_CLUSTER,
        cl::FAN_CONTROL => FAN_CLUSTER,
        cl::VALVE => match v {
            0 => VALVE_CLUSTER,
            _ => VALVE_LEVEL,
        },
        cl::ELECTRICAL_POWER => EPM_CLUSTER,
        cl::ELECTRICAL_ENERGY => EEM_CLUSTER,
        cl::POWER_TOPOLOGY => TOPO_CLUSTER,
        cl::AIR_QUALITY => AQ_CLUSTER,
        cl::CO2 => CO2_CLUSTER,
        cl::CO => CO_CLUSTER,
        cl::NO2 => NO2_CLUSTER,
        cl::OZONE => O3_CLUSTER,
        cl::PM1 => PM1_CLUSTER,
        cl::PM25 => PM25_CLUSTER,
        cl::PM10 => PM10_CLUSTER,
        cl::TVOC => TVOC_CLUSTER,
        cl::FORMALDEHYDE => HCHO_CLUSTER,
        cl::RADON => RADON_CLUSTER,
        cl::SMOKE_CO_ALARM => match v {
            1 => SMOKE_CLUSTER,
            2 => CO_ALARM_CLUSTER,
            _ => SMOKE_CO_CLUSTER,
        },
        cl::SWITCH => SWITCH_CLUSTER,
        _ => return None,
    })
}

const WC_OPEN_CLOSE: Cluster<'static> = wc::FULL_CLUSTER
    .with_revision(5)
    .with_features(wc::Feature::LIFT.bits())
    .with_attrs(with!(
        required;
        wc::AttributeId::Type
            | wc::AttributeId::ConfigStatus
            | wc::AttributeId::OperationalStatus
            | wc::AttributeId::EndProductType
            | wc::AttributeId::Mode
    ))
    .with_cmds(with!(
        wc::CommandId::UpOrOpen | wc::CommandId::DownOrClose | wc::CommandId::StopMotion
    ));

const WC_LIFT: Cluster<'static> = wc::FULL_CLUSTER
    .with_revision(5)
    .with_features(wc::Feature::LIFT.bits() | wc::Feature::POSITION_AWARE_LIFT.bits())
    .with_attrs(with!(
        required;
        wc::AttributeId::Type
            | wc::AttributeId::ConfigStatus
            | wc::AttributeId::OperationalStatus
            | wc::AttributeId::EndProductType
            | wc::AttributeId::Mode
            | wc::AttributeId::TargetPositionLiftPercent100ths
            | wc::AttributeId::CurrentPositionLiftPercent100ths
    ))
    .with_cmds(with!(
        wc::CommandId::UpOrOpen
            | wc::CommandId::DownOrClose
            | wc::CommandId::StopMotion
            | wc::CommandId::GoToLiftPercentage
    ));

const WC_TILT: Cluster<'static> = wc::FULL_CLUSTER
    .with_revision(5)
    .with_features(wc::Feature::TILT.bits() | wc::Feature::POSITION_AWARE_TILT.bits())
    .with_attrs(with!(
        required;
        wc::AttributeId::Type
            | wc::AttributeId::ConfigStatus
            | wc::AttributeId::OperationalStatus
            | wc::AttributeId::EndProductType
            | wc::AttributeId::Mode
            | wc::AttributeId::TargetPositionTiltPercent100ths
            | wc::AttributeId::CurrentPositionTiltPercent100ths
    ))
    .with_cmds(with!(
        wc::CommandId::UpOrOpen
            | wc::CommandId::DownOrClose
            | wc::CommandId::StopMotion
            | wc::CommandId::GoToTiltPercentage
    ));

const WC_LIFT_TILT: Cluster<'static> = wc::FULL_CLUSTER
    .with_revision(5)
    .with_features(
        wc::Feature::LIFT.bits()
            | wc::Feature::POSITION_AWARE_LIFT.bits()
            | wc::Feature::TILT.bits()
            | wc::Feature::POSITION_AWARE_TILT.bits(),
    )
    .with_attrs(with!(
        required;
        wc::AttributeId::Type
            | wc::AttributeId::ConfigStatus
            | wc::AttributeId::OperationalStatus
            | wc::AttributeId::EndProductType
            | wc::AttributeId::Mode
            | wc::AttributeId::TargetPositionLiftPercent100ths
            | wc::AttributeId::CurrentPositionLiftPercent100ths
            | wc::AttributeId::TargetPositionTiltPercent100ths
            | wc::AttributeId::CurrentPositionTiltPercent100ths
    ))
    .with_cmds(with!(
        wc::CommandId::UpOrOpen
            | wc::CommandId::DownOrClose
            | wc::CommandId::StopMotion
            | wc::CommandId::GoToLiftPercentage
            | wc::CommandId::GoToTiltPercentage
    ));

const THERMO_HEAT: Cluster<'static> = ts::FULL_CLUSTER
    .with_features(ts::Feature::HEATING.bits())
    .with_attrs(with!(
        required;
        ts::AttributeId::LocalTemperature
            | ts::AttributeId::ControlSequenceOfOperation
            | ts::AttributeId::SystemMode
            | ts::AttributeId::ThermostatRunningState
            | ts::AttributeId::OccupiedHeatingSetpoint
            | ts::AttributeId::AbsMinHeatSetpointLimit
            | ts::AttributeId::AbsMaxHeatSetpointLimit
            | ts::AttributeId::MinHeatSetpointLimit
            | ts::AttributeId::MaxHeatSetpointLimit
    ))
    .with_cmds(with!(ts::CommandId::SetpointRaiseLower));

const THERMO_COOL: Cluster<'static> = ts::FULL_CLUSTER
    .with_features(ts::Feature::COOLING.bits())
    .with_attrs(with!(
        required;
        ts::AttributeId::LocalTemperature
            | ts::AttributeId::ControlSequenceOfOperation
            | ts::AttributeId::SystemMode
            | ts::AttributeId::ThermostatRunningState
            | ts::AttributeId::OccupiedCoolingSetpoint
            | ts::AttributeId::AbsMinCoolSetpointLimit
            | ts::AttributeId::AbsMaxCoolSetpointLimit
            | ts::AttributeId::MinCoolSetpointLimit
            | ts::AttributeId::MaxCoolSetpointLimit
    ))
    .with_cmds(with!(ts::CommandId::SetpointRaiseLower));

const THERMO_HEAT_COOL: Cluster<'static> = ts::FULL_CLUSTER
    .with_features(ts::Feature::HEATING.bits() | ts::Feature::COOLING.bits())
    .with_attrs(with!(
        required;
        ts::AttributeId::LocalTemperature
            | ts::AttributeId::ControlSequenceOfOperation
            | ts::AttributeId::SystemMode
            | ts::AttributeId::ThermostatRunningState
            | ts::AttributeId::OccupiedHeatingSetpoint
            | ts::AttributeId::AbsMinHeatSetpointLimit
            | ts::AttributeId::AbsMaxHeatSetpointLimit
            | ts::AttributeId::MinHeatSetpointLimit
            | ts::AttributeId::MaxHeatSetpointLimit
            | ts::AttributeId::OccupiedCoolingSetpoint
            | ts::AttributeId::AbsMinCoolSetpointLimit
            | ts::AttributeId::AbsMaxCoolSetpointLimit
            | ts::AttributeId::MinCoolSetpointLimit
            | ts::AttributeId::MaxCoolSetpointLimit
    ))
    .with_cmds(with!(ts::CommandId::SetpointRaiseLower));

const LOCK_CLUSTER: Cluster<'static> = dl::FULL_CLUSTER
    .with_features(0)
    .with_attrs(with!(
        required;
        dl::AttributeId::LockState
            | dl::AttributeId::LockType
            | dl::AttributeId::ActuatorEnabled
            | dl::AttributeId::OperatingMode
            | dl::AttributeId::SupportedOperatingModes
    ))
    .with_cmds(with!(dl::CommandId::LockDoor | dl::CommandId::UnlockDoor));

const FAN_CLUSTER: Cluster<'static> = fc::FULL_CLUSTER
    .with_features(0)
    .with_attrs(with!(
        required;
        fc::AttributeId::FanMode
            | fc::AttributeId::FanModeSequence
            | fc::AttributeId::PercentSetting
            | fc::AttributeId::PercentCurrent
    ))
    .with_cmds(with!());

const VALVE_CLUSTER: Cluster<'static> = vcc::FULL_CLUSTER
    .with_features(0)
    .with_attrs(with!(
        required;
        vcc::AttributeId::OpenDuration
            | vcc::AttributeId::DefaultOpenDuration
            | vcc::AttributeId::RemainingDuration
            | vcc::AttributeId::CurrentState
            | vcc::AttributeId::TargetState
    ))
    .with_cmds(with!(vcc::CommandId::Open | vcc::CommandId::Close));

const VALVE_LEVEL: Cluster<'static> = vcc::FULL_CLUSTER
    .with_features(vcc::Feature::LEVEL.bits())
    .with_attrs(with!(
        required;
        vcc::AttributeId::OpenDuration
            | vcc::AttributeId::DefaultOpenDuration
            | vcc::AttributeId::RemainingDuration
            | vcc::AttributeId::CurrentState
            | vcc::AttributeId::TargetState
            | vcc::AttributeId::CurrentLevel
            | vcc::AttributeId::TargetLevel
    ))
    .with_cmds(with!(vcc::CommandId::Open | vcc::CommandId::Close));

const EPM_CLUSTER: Cluster<'static> = epm::FULL_CLUSTER
    .with_features(epm::Feature::ALTERNATING_CURRENT.bits())
    .with_attrs(with!(
        required;
        epm::AttributeId::PowerMode
            | epm::AttributeId::NumberOfMeasurementTypes
            | epm::AttributeId::Accuracy
            | epm::AttributeId::Voltage
            | epm::AttributeId::ActiveCurrent
            | epm::AttributeId::ActivePower
    ))
    .with_cmds(with!());

const EEM_CLUSTER: Cluster<'static> = eem::FULL_CLUSTER
    .with_features(eem::Feature::IMPORTED_ENERGY.bits() | eem::Feature::CUMULATIVE_ENERGY.bits())
    .with_attrs(with!(
        required;
        eem::AttributeId::Accuracy | eem::AttributeId::CumulativeEnergyImported
    ))
    .with_cmds(with!());

const TOPO_CLUSTER: Cluster<'static> = pt::FULL_CLUSTER
    .with_features(pt::Feature::NODE_TOPOLOGY.bits())
    .with_attrs(with!(required))
    .with_cmds(with!());

const AQ_CLUSTER: Cluster<'static> = aq::FULL_CLUSTER
    .with_features(
        aq::Feature::FAIR.bits()
            | aq::Feature::MODERATE.bits()
            | aq::Feature::VERY_POOR.bits()
            | aq::Feature::EXTREMELY_POOR.bits(),
    )
    .with_attrs(with!(required))
    .with_cmds(with!());

macro_rules! conc_cluster {
    ($m:ident) => {
        $m::FULL_CLUSTER
            .with_features($m::Feature::NUMERIC_MEASUREMENT.bits())
            .with_attrs(with!(
                required;
                $m::AttributeId::MeasuredValue
                    | $m::AttributeId::MinMeasuredValue
                    | $m::AttributeId::MaxMeasuredValue
                    | $m::AttributeId::MeasurementUnit
                    | $m::AttributeId::MeasurementMedium
            ))
            .with_cmds(with!())
    };
}

const CO2_CLUSTER: Cluster<'static> = conc_cluster!(co2m);
const CO_CLUSTER: Cluster<'static> = conc_cluster!(com);
const NO2_CLUSTER: Cluster<'static> = conc_cluster!(no2m);
const O3_CLUSTER: Cluster<'static> = conc_cluster!(o3m);
const PM1_CLUSTER: Cluster<'static> = conc_cluster!(pm1m);
const PM25_CLUSTER: Cluster<'static> = conc_cluster!(pm25m);
const PM10_CLUSTER: Cluster<'static> = conc_cluster!(pm10m);
const TVOC_CLUSTER: Cluster<'static> = conc_cluster!(tvocm);
const HCHO_CLUSTER: Cluster<'static> = conc_cluster!(hchom);
const RADON_CLUSTER: Cluster<'static> = conc_cluster!(rnm);

const SMOKE_CLUSTER: Cluster<'static> = sca::FULL_CLUSTER
    .with_features(sca::Feature::SMOKE_ALARM.bits())
    .with_attrs(with!(
        required;
        sca::AttributeId::ExpressedState
            | sca::AttributeId::SmokeState
            | sca::AttributeId::BatteryAlert
            | sca::AttributeId::TestInProgress
            | sca::AttributeId::HardwareFaultAlert
            | sca::AttributeId::EndOfServiceAlert
    ))
    .with_cmds(with!());

const CO_ALARM_CLUSTER: Cluster<'static> = sca::FULL_CLUSTER
    .with_features(sca::Feature::CO_ALARM.bits())
    .with_attrs(with!(
        required;
        sca::AttributeId::ExpressedState
            | sca::AttributeId::COState
            | sca::AttributeId::BatteryAlert
            | sca::AttributeId::TestInProgress
            | sca::AttributeId::HardwareFaultAlert
            | sca::AttributeId::EndOfServiceAlert
    ))
    .with_cmds(with!());

const SMOKE_CO_CLUSTER: Cluster<'static> = sca::FULL_CLUSTER
    .with_features(sca::Feature::SMOKE_ALARM.bits() | sca::Feature::CO_ALARM.bits())
    .with_attrs(with!(
        required;
        sca::AttributeId::ExpressedState
            | sca::AttributeId::SmokeState
            | sca::AttributeId::COState
            | sca::AttributeId::BatteryAlert
            | sca::AttributeId::TestInProgress
            | sca::AttributeId::HardwareFaultAlert
            | sca::AttributeId::EndOfServiceAlert
    ))
    .with_cmds(with!());

const SWITCH_CLUSTER: Cluster<'static> = sw::FULL_CLUSTER
    .with_features(
        sw::Feature::MOMENTARY_SWITCH.bits() | sw::Feature::MOMENTARY_SWITCH_RELEASE.bits(),
    )
    .with_attrs(with!(
        required;
        sw::AttributeId::NumberOfPositions | sw::AttributeId::CurrentPosition
    ))
    .with_cmds(with!());

/// [`Metadata`] of the dynamic node.
pub struct Meta<'a, H>(&'a Dm<H>);

impl<H> Metadata for Meta<'_, H> {
    fn access<F, R>(&self, f: F) -> R
    where
        F: FnOnce(&Node<'_>) -> R,
    {
        let eps = self.0.meta.borrow().clone();
        f(&Node::new(&eps))
    }
}

/// The background task of the data model.
pub struct Pump<'a, H>(&'a Dm<H>, &'a Matter<'a>);

impl<H: HubSide> rs_matter::dm::Handler for Pump<'_, H> {
    fn read(
        &self,
        _ctx: impl ReadContext,
        _reply: impl rs_matter::dm::ReadReply,
    ) -> Result<(), Error> {
        Err(ErrorCode::AttributeNotFound.into())
    }

    fn bump_dataver(&self, _ctx: impl rs_matter::dm::MatchContext) {}

    fn run(
        &self,
        ctx: impl HandlerContext,
    ) -> impl core::future::Future<Output = Result<(), Error>> {
        self.0.pump(ctx, self.1)
    }
}

impl<H: HubSide> rs_matter::dm::NonBlockingHandler for Pump<'_, H> {}

/// The cluster handlers: one value serves every cluster.
pub struct Handlers<'a, H>(&'a Dm<H>);

impl<H> Clone for Handlers<'_, H> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<H> Copy for Handlers<'_, H> {}

fn ep_of(ctx: &impl ReadContext) -> EndptId {
    ctx.attr().endpoint_id
}

fn cmd_ep(ctx: &impl InvokeContext) -> EndptId {
    ctx.cmd().endpoint_id
}

fn null<T>(v: Option<T>) -> Nullable<T> {
    match v {
        Some(v) => Nullable::some(v),
        None => Nullable::none(),
    }
}

/// Writes of settings the bridge has no use for: accepted, not kept.
fn ignore_write(ctx: &impl WriteContext) -> Result<(), Error> {
    ctx.notify_changed();
    Ok(())
}

fn not_here() -> Result<(), Error> {
    Err(ErrorCode::CommandNotFound.into())
}

impl<H: HubSide> Handlers<'_, H> {
    fn ep<R>(&self, ep: EndptId, f: impl FnOnce(&Ep) -> R) -> Result<R, Error> {
        self.0.with_ep(ep, f)
    }

    fn info(
        &self,
        ctx: &impl ReadContext,
        max: usize,
        f: impl FnOnce(&crate::bridge::Info) -> &str,
    ) -> Result<String, Error> {
        self.ep(ep_of(ctx), |e| {
            e.info
                .as_ref()
                .map(|i| clip(f(i), max).to_string())
                .unwrap_or_default()
        })
    }

    fn meta_ep<R>(
        &self,
        ep: EndptId,
        f: impl FnOnce(&Endpoint<'static>) -> Result<R, Error>,
    ) -> Result<R, Error> {
        let eps = self.0.meta.borrow().clone();
        let e = eps
            .iter()
            .find(|e| e.id == ep)
            .ok_or(ErrorCode::EndpointNotFound)?;
        f(e)
    }

    fn parts(&self, ep: EndptId) -> Vec<EndptId> {
        let b = self.0.bridge.borrow();
        if ep == AGGREGATOR_EP {
            b.endpoints().keys().copied().collect()
        } else {
            b.ep(ep).map(|e| e.children.clone()).unwrap_or_default()
        }
    }

    fn level_now(&self, ep: EndptId) -> u8 {
        self.0
            .with_ep(ep, |e| e.vals.level.unwrap_or(254))
            .unwrap_or(254)
    }

    /// Step as a MoveToLevel: `up` by `step`.
    fn level_by(
        &self,
        ep: EndptId,
        up: bool,
        step: u8,
        transition_ds: Option<u16>,
        with_on_off: bool,
    ) -> Result<(), Error> {
        let now = self.level_now(ep);
        let level = if up {
            now.saturating_add(step).min(254)
        } else {
            now.saturating_sub(step).max(1)
        };
        self.0.command(
            ep,
            Cmd::Level {
                level,
                transition_ds,
                with_on_off,
            },
        )
    }

    /// Move at `rate` units/s to the top or the bottom: a MoveToLevel
    /// with the transition that takes.
    fn level_move(
        &self,
        ep: EndptId,
        up: bool,
        rate: Option<u8>,
        with_on_off: bool,
    ) -> Result<(), Error> {
        let now = self.level_now(ep);
        let span = if up { 254 - now } else { now.saturating_sub(1) };
        let t = rate
            .filter(|r| *r > 0)
            .map(|r| (u16::from(span) * 10) / u16::from(r));
        self.level_by(ep, up, 254, t, with_on_off)
    }

    fn ct_range(&self, ep: EndptId) -> Result<(u16, u16), Error> {
        self.ep(ep, |e| e.light().and_then(|c| c.ct))?
            .ok_or_else(|| ErrorCode::AttributeNotFound.into())
    }

    fn ct_by(
        &self,
        ep: EndptId,
        up: bool,
        step: u16,
        transition_ds: Option<u16>,
    ) -> Result<(), Error> {
        let (lo, hi) = self.ct_range(ep)?;
        let now = self.ep(ep, |e| e.vals.mireds.unwrap_or(lo))?;
        let mireds = if up {
            now.saturating_add(step).min(hi)
        } else {
            now.saturating_sub(step).max(lo)
        };
        self.0.command(
            ep,
            Cmd::ColorTemp {
                mireds,
                transition_ds,
            },
        )
    }
}

macro_rules! dataver {
    ($f:ident) => {
        fn dataver(&self) -> u32 {
            self.0.dv.$f.get()
        }
        fn dataver_changed(&self) {
            self.0.dv.$f.changed();
        }
    };
}

fn u16_list<P: TLVBuilderParent>(
    ids: &[u16],
    builder: ArrayAttributeRead<ToTLVArrayBuilder<P, u16>, ToTLVBuilder<P, u16>>,
) -> Result<P, Error> {
    match builder {
        ArrayAttributeRead::ReadAll(mut b) => {
            for id in ids {
                b = b.push(id)?;
            }
            Ok(b.end()?)
        }
        ArrayAttributeRead::ReadOne(i, b) => {
            Ok(b.set(ids.get(i as usize).ok_or(ErrorCode::ConstraintError)?)?)
        }
        ArrayAttributeRead::ReadNone(b) => Ok(b.end()?),
    }
}

fn u32_list<P: TLVBuilderParent>(
    ids: &[u32],
    builder: ArrayAttributeRead<ToTLVArrayBuilder<P, u32>, ToTLVBuilder<P, u32>>,
) -> Result<P, Error> {
    match builder {
        ArrayAttributeRead::ReadAll(mut b) => {
            for id in ids {
                b = b.push(id)?;
            }
            Ok(b.end()?)
        }
        ArrayAttributeRead::ReadOne(i, b) => {
            Ok(b.set(ids.get(i as usize).ok_or(ErrorCode::ConstraintError)?)?)
        }
        ArrayAttributeRead::ReadNone(b) => Ok(b.end()?),
    }
}

impl<H: HubSide> desc::ClusterHandler for Handlers<'_, H> {
    const CLUSTER: Cluster<'static> = DESC_TAG_CLUSTER;
    dataver!(desc);

    fn device_type_list<P: TLVBuilderParent>(
        &self,
        ctx: impl ReadContext,
        builder: ArrayAttributeRead<
            desc::DeviceTypeStructArrayBuilder<P>,
            desc::DeviceTypeStructBuilder<P>,
        >,
    ) -> Result<P, Error> {
        self.meta_ep(ep_of(&ctx), |e| match builder {
            ArrayAttributeRead::ReadAll(mut b) => {
                for d in e.device_types {
                    b = b
                        .push()?
                        .device_type(d.dtype as _)?
                        .revision(d.drev)?
                        .end()?;
                }
                b.end()
            }
            ArrayAttributeRead::ReadOne(i, b) => {
                let d = e
                    .device_types
                    .get(i as usize)
                    .ok_or(ErrorCode::ConstraintError)?;
                b.device_type(d.dtype as _)?.revision(d.drev)?.end()
            }
            ArrayAttributeRead::ReadNone(b) => b.end(),
        })
    }

    fn server_list<P: TLVBuilderParent>(
        &self,
        ctx: impl ReadContext,
        builder: ArrayAttributeRead<ToTLVArrayBuilder<P, ClusterId>, ToTLVBuilder<P, ClusterId>>,
    ) -> Result<P, Error> {
        let ids: Vec<u32> = self.meta_ep(ep_of(&ctx), |e| {
            Ok(e.clusters.iter().map(|c| c.id).collect())
        })?;
        u32_list(&ids, builder)
    }

    fn client_list<P: TLVBuilderParent>(
        &self,
        _ctx: impl ReadContext,
        builder: ArrayAttributeRead<ToTLVArrayBuilder<P, ClusterId>, ToTLVBuilder<P, ClusterId>>,
    ) -> Result<P, Error> {
        u32_list(&[], builder)
    }

    fn parts_list<P: TLVBuilderParent>(
        &self,
        ctx: impl ReadContext,
        builder: ArrayAttributeRead<ToTLVArrayBuilder<P, EndptId>, ToTLVBuilder<P, EndptId>>,
    ) -> Result<P, Error> {
        u16_list(&self.parts(ep_of(&ctx)), builder)
    }

    /// A button's one tag: its function in the Switches namespace and its
    /// name (distinct among the device's buttons).
    fn tag_list<P: TLVBuilderParent>(
        &self,
        ctx: impl ReadContext,
        builder: ArrayAttributeRead<
            globals::SemanticTagStructArrayBuilder<P>,
            globals::SemanticTagStructBuilder<P>,
        >,
    ) -> Result<P, Error> {
        let event = self
            .ep(ep_of(&ctx), |e| e.label.clone())?
            .ok_or(ErrorCode::AttributeNotFound)?;
        match builder {
            ArrayAttributeRead::ReadAll(b) => button_tag_entry(b.push()?, &event)?.end(),
            ArrayAttributeRead::ReadOne(0, b) => button_tag_entry(b, &event),
            ArrayAttributeRead::ReadOne(..) => Err(ErrorCode::ConstraintError.into()),
            ArrayAttributeRead::ReadNone(b) => b.end(),
        }
    }
}

fn button_tag_entry<P: TLVBuilderParent>(
    b: globals::SemanticTagStructBuilder<P>,
    event: &str,
) -> Result<P, Error> {
    b.mfg_code(Nullable::none())?
        .namespace_id(NS_SWITCHES)?
        .tag(button_tag(event))?
        .label(Some(Nullable::some(button_label(event).as_str())))?
        .end()
}

fn button_label_entry<P: TLVBuilderParent>(
    b: globals::LabelStructBuilder<P>,
    event: &str,
) -> Result<P, Error> {
    b.label(LABEL_KEY)?
        .value(button_label(event).as_str())?
        .end()
}

impl<H: HubSide> fl::ClusterHandler for Handlers<'_, H> {
    const CLUSTER: Cluster<'static> = LABEL_CLUSTER;
    dataver!(label);

    fn label_list<P: TLVBuilderParent>(
        &self,
        ctx: impl ReadContext,
        builder: ArrayAttributeRead<
            globals::LabelStructArrayBuilder<P>,
            globals::LabelStructBuilder<P>,
        >,
    ) -> Result<P, Error> {
        let event = self
            .ep(ep_of(&ctx), |e| e.label.clone())?
            .ok_or(ErrorCode::AttributeNotFound)?;
        match builder {
            ArrayAttributeRead::ReadAll(b) => button_label_entry(b.push()?, &event)?.end(),
            ArrayAttributeRead::ReadOne(0, b) => button_label_entry(b, &event),
            ArrayAttributeRead::ReadOne(..) => Err(ErrorCode::ConstraintError.into()),
            ArrayAttributeRead::ReadNone(b) => b.end(),
        }
    }
}

impl<H: HubSide> bdbi::ClusterHandler for Handlers<'_, H> {
    const CLUSTER: Cluster<'static> = BDBI_CLUSTER;
    dataver!(bdbi);

    fn vendor_name<P: TLVBuilderParent>(
        &self,
        ctx: impl ReadContext,
        b: Utf8StrBuilder<P>,
    ) -> Result<P, Error> {
        Ok(b.set(&self.info(&ctx, 32, |i| &i.vendor)?)?)
    }

    fn product_name<P: TLVBuilderParent>(
        &self,
        ctx: impl ReadContext,
        b: Utf8StrBuilder<P>,
    ) -> Result<P, Error> {
        Ok(b.set(&self.info(&ctx, 32, |i| &i.product)?)?)
    }

    fn vendor_id(&self, _ctx: impl ReadContext) -> Result<u16, Error> {
        Ok(crate::service::VID)
    }

    fn product_id(&self, _ctx: impl ReadContext) -> Result<u16, Error> {
        Ok(crate::service::PID)
    }

    fn node_label<P: TLVBuilderParent>(
        &self,
        ctx: impl ReadContext,
        b: Utf8StrBuilder<P>,
    ) -> Result<P, Error> {
        Ok(b.set(&self.info(&ctx, 32, |i| &i.name)?)?)
    }

    fn software_version_string<P: TLVBuilderParent>(
        &self,
        ctx: impl ReadContext,
        b: Utf8StrBuilder<P>,
    ) -> Result<P, Error> {
        Ok(b.set(&self.info(&ctx, 64, |i| &i.sw)?)?)
    }

    fn serial_number<P: TLVBuilderParent>(
        &self,
        ctx: impl ReadContext,
        b: Utf8StrBuilder<P>,
    ) -> Result<P, Error> {
        Ok(b.set(&self.info(&ctx, 32, |i| &i.serial)?)?)
    }

    fn unique_id<P: TLVBuilderParent>(
        &self,
        ctx: impl ReadContext,
        b: Utf8StrBuilder<P>,
    ) -> Result<P, Error> {
        Ok(b.set(&self.info(&ctx, 32, |i| &i.unique_id)?)?)
    }

    fn reachable(&self, ctx: impl ReadContext) -> Result<bool, Error> {
        self.ep(ep_of(&ctx), |e| e.info.as_ref().is_none_or(|i| i.reachable))
    }

    fn handle_keep_active(
        &self,
        _ctx: impl InvokeContext,
        _request: bdbi::KeepActiveRequest<'_>,
    ) -> Result<(), Error> {
        not_here()
    }
}

impl<H: HubSide> oo::ClusterHandler for Handlers<'_, H> {
    const CLUSTER: Cluster<'static> = ON_OFF_CLUSTER;
    dataver!(on_off);

    fn on_off(&self, ctx: impl ReadContext) -> Result<bool, Error> {
        self.ep(ep_of(&ctx), |e| e.vals.on.unwrap_or(false))
    }

    fn global_scene_control(&self, _ctx: impl ReadContext) -> Result<bool, Error> {
        Ok(true)
    }

    fn on_time(&self, _ctx: impl ReadContext) -> Result<u16, Error> {
        Ok(0)
    }

    fn off_wait_time(&self, _ctx: impl ReadContext) -> Result<u16, Error> {
        Ok(0)
    }

    fn start_up_on_off(
        &self,
        _ctx: impl ReadContext,
    ) -> Result<Nullable<oo::StartUpOnOffEnum>, Error> {
        Ok(Nullable::none())
    }

    fn set_on_time(&self, ctx: impl WriteContext, _value: u16) -> Result<(), Error> {
        ignore_write(&ctx)
    }

    fn set_off_wait_time(&self, ctx: impl WriteContext, _value: u16) -> Result<(), Error> {
        ignore_write(&ctx)
    }

    fn set_start_up_on_off(
        &self,
        ctx: impl WriteContext,
        _value: Nullable<oo::StartUpOnOffEnum>,
    ) -> Result<(), Error> {
        ignore_write(&ctx)
    }

    fn handle_off(&self, ctx: impl InvokeContext) -> Result<(), Error> {
        self.0.command(cmd_ep(&ctx), Cmd::OnOff(false))
    }

    fn handle_on(&self, ctx: impl InvokeContext) -> Result<(), Error> {
        self.0.command(cmd_ep(&ctx), Cmd::OnOff(true))
    }

    fn handle_toggle(&self, ctx: impl InvokeContext) -> Result<(), Error> {
        self.0.command(cmd_ep(&ctx), Cmd::Toggle)
    }

    fn handle_off_with_effect(
        &self,
        ctx: impl InvokeContext,
        _request: oo::OffWithEffectRequest<'_>,
    ) -> Result<(), Error> {
        self.0.command(cmd_ep(&ctx), Cmd::OnOff(false))
    }

    fn handle_on_with_recall_global_scene(&self, ctx: impl InvokeContext) -> Result<(), Error> {
        self.0.command(cmd_ep(&ctx), Cmd::OnOff(true))
    }

    fn handle_on_with_timed_off(
        &self,
        ctx: impl InvokeContext,
        _request: oo::OnWithTimedOffRequest<'_>,
    ) -> Result<(), Error> {
        self.0.command(cmd_ep(&ctx), Cmd::OnOff(true))
    }
}

impl<H: HubSide> lc::ClusterHandler for Handlers<'_, H> {
    const CLUSTER: Cluster<'static> = LEVEL_CLUSTER;
    dataver!(level);

    fn current_level(&self, ctx: impl ReadContext) -> Result<Nullable<u8>, Error> {
        self.ep(ep_of(&ctx), |e| null(e.vals.level))
    }

    fn remaining_time(&self, _ctx: impl ReadContext) -> Result<u16, Error> {
        Ok(0)
    }

    fn min_level(&self, _ctx: impl ReadContext) -> Result<u8, Error> {
        Ok(1)
    }

    fn max_level(&self, _ctx: impl ReadContext) -> Result<u8, Error> {
        Ok(254)
    }

    fn options(&self, _ctx: impl ReadContext) -> Result<lc::OptionsBitmap, Error> {
        Ok(lc::OptionsBitmap::empty())
    }

    fn on_level(&self, _ctx: impl ReadContext) -> Result<Nullable<u8>, Error> {
        Ok(Nullable::none())
    }

    fn start_up_current_level(&self, _ctx: impl ReadContext) -> Result<Nullable<u8>, Error> {
        Ok(Nullable::none())
    }

    fn set_options(&self, ctx: impl WriteContext, _value: lc::OptionsBitmap) -> Result<(), Error> {
        ignore_write(&ctx)
    }

    fn set_on_level(&self, ctx: impl WriteContext, _value: Nullable<u8>) -> Result<(), Error> {
        ignore_write(&ctx)
    }

    fn set_start_up_current_level(
        &self,
        ctx: impl WriteContext,
        _value: Nullable<u8>,
    ) -> Result<(), Error> {
        ignore_write(&ctx)
    }

    fn handle_move_to_level(
        &self,
        ctx: impl InvokeContext,
        r: lc::MoveToLevelRequest<'_>,
    ) -> Result<(), Error> {
        let t = r.transition_time()?.into_option();
        self.0.command(
            cmd_ep(&ctx),
            Cmd::Level {
                level: r.level()?,
                transition_ds: t,
                with_on_off: false,
            },
        )
    }

    fn handle_move(&self, ctx: impl InvokeContext, r: lc::MoveRequest<'_>) -> Result<(), Error> {
        self.level_move(
            cmd_ep(&ctx),
            r.move_mode()? == lc::MoveModeEnum::Up,
            r.rate()?.into_option(),
            false,
        )
    }

    fn handle_step(&self, ctx: impl InvokeContext, r: lc::StepRequest<'_>) -> Result<(), Error> {
        let t = r.transition_time()?.into_option();
        self.level_by(
            cmd_ep(&ctx),
            r.step_mode()? == lc::StepModeEnum::Up,
            r.step_size()?,
            t,
            false,
        )
    }

    fn handle_stop(&self, _ctx: impl InvokeContext, _r: lc::StopRequest<'_>) -> Result<(), Error> {
        // The device runs its own transition; the hub has no stop for it.
        Ok(())
    }

    fn handle_move_to_level_with_on_off(
        &self,
        ctx: impl InvokeContext,
        r: lc::MoveToLevelWithOnOffRequest<'_>,
    ) -> Result<(), Error> {
        let t = r.transition_time()?.into_option();
        self.0.command(
            cmd_ep(&ctx),
            Cmd::Level {
                level: r.level()?,
                transition_ds: t,
                with_on_off: true,
            },
        )
    }

    fn handle_move_with_on_off(
        &self,
        ctx: impl InvokeContext,
        r: lc::MoveWithOnOffRequest<'_>,
    ) -> Result<(), Error> {
        self.level_move(
            cmd_ep(&ctx),
            r.move_mode()? == lc::MoveModeEnum::Up,
            r.rate()?.into_option(),
            true,
        )
    }

    fn handle_step_with_on_off(
        &self,
        ctx: impl InvokeContext,
        r: lc::StepWithOnOffRequest<'_>,
    ) -> Result<(), Error> {
        let t = r.transition_time()?.into_option();
        self.level_by(
            cmd_ep(&ctx),
            r.step_mode()? == lc::StepModeEnum::Up,
            r.step_size()?,
            t,
            true,
        )
    }

    fn handle_stop_with_on_off(
        &self,
        _ctx: impl InvokeContext,
        _r: lc::StopWithOnOffRequest<'_>,
    ) -> Result<(), Error> {
        Ok(())
    }

    fn handle_move_to_closest_frequency(
        &self,
        _ctx: impl InvokeContext,
        _r: lc::MoveToClosestFrequencyRequest<'_>,
    ) -> Result<(), Error> {
        not_here()
    }
}

impl<H: HubSide> cc::ClusterHandler for Handlers<'_, H> {
    const CLUSTER: Cluster<'static> = COLOR_CT_XY;
    dataver!(color);

    fn remaining_time(&self, _ctx: impl ReadContext) -> Result<u16, Error> {
        Ok(0)
    }

    fn current_x(&self, ctx: impl ReadContext) -> Result<u16, Error> {
        self.ep(ep_of(&ctx), |e| e.vals.x.unwrap_or(0x616B))
    }

    fn current_y(&self, ctx: impl ReadContext) -> Result<u16, Error> {
        self.ep(ep_of(&ctx), |e| e.vals.y.unwrap_or(0x607D))
    }

    fn color_temperature_mireds(&self, ctx: impl ReadContext) -> Result<u16, Error> {
        let (lo, _) = self.ct_range(ep_of(&ctx)).unwrap_or((250, 454));
        self.ep(ep_of(&ctx), |e| e.vals.mireds.unwrap_or(lo))
    }

    fn color_mode(&self, ctx: impl ReadContext) -> Result<cc::ColorModeEnum, Error> {
        self.ep(ep_of(&ctx), |e| match e.vals.color_mode {
            crate::bridge::color_mode::XY => cc::ColorModeEnum::CurrentXAndCurrentY,
            crate::bridge::color_mode::TEMPERATURE => cc::ColorModeEnum::ColorTemperatureMireds,
            _ => cc::ColorModeEnum::CurrentHueAndCurrentSaturation,
        })
    }

    fn enhanced_color_mode(
        &self,
        ctx: impl ReadContext,
    ) -> Result<cc::EnhancedColorModeEnum, Error> {
        self.ep(ep_of(&ctx), |e| match e.vals.color_mode {
            crate::bridge::color_mode::XY => cc::EnhancedColorModeEnum::CurrentXAndCurrentY,
            crate::bridge::color_mode::TEMPERATURE => {
                cc::EnhancedColorModeEnum::ColorTemperatureMireds
            }
            _ => cc::EnhancedColorModeEnum::CurrentHueAndCurrentSaturation,
        })
    }

    fn options(&self, _ctx: impl ReadContext) -> Result<cc::OptionsBitmap, Error> {
        Ok(cc::OptionsBitmap::empty())
    }

    fn number_of_primaries(&self, _ctx: impl ReadContext) -> Result<Nullable<u8>, Error> {
        Ok(Nullable::none())
    }

    fn color_capabilities(
        &self,
        ctx: impl ReadContext,
    ) -> Result<cc::ColorCapabilitiesBitmap, Error> {
        self.ep(ep_of(&ctx), |e| {
            let mut c = cc::ColorCapabilitiesBitmap::empty();
            if let Some(l) = e.light() {
                if l.ct.is_some() {
                    c |= cc::ColorCapabilitiesBitmap::COLOR_TEMPERATURE;
                }
                if l.xy {
                    c |= cc::ColorCapabilitiesBitmap::XY;
                }
            }
            c
        })
    }

    fn color_temp_physical_min_mireds(&self, ctx: impl ReadContext) -> Result<u16, Error> {
        Ok(self.ct_range(ep_of(&ctx))?.0)
    }

    fn color_temp_physical_max_mireds(&self, ctx: impl ReadContext) -> Result<u16, Error> {
        Ok(self.ct_range(ep_of(&ctx))?.1)
    }

    fn couple_color_temp_to_level_min_mireds(&self, ctx: impl ReadContext) -> Result<u16, Error> {
        Ok(self.ct_range(ep_of(&ctx))?.0)
    }

    fn start_up_color_temperature_mireds(
        &self,
        _ctx: impl ReadContext,
    ) -> Result<Nullable<u16>, Error> {
        Ok(Nullable::none())
    }

    fn set_options(&self, ctx: impl WriteContext, _value: cc::OptionsBitmap) -> Result<(), Error> {
        ignore_write(&ctx)
    }

    fn set_start_up_color_temperature_mireds(
        &self,
        ctx: impl WriteContext,
        _value: Nullable<u16>,
    ) -> Result<(), Error> {
        ignore_write(&ctx)
    }

    fn handle_move_to_color_temperature(
        &self,
        ctx: impl InvokeContext,
        r: cc::MoveToColorTemperatureRequest<'_>,
    ) -> Result<(), Error> {
        let t = Some(r.transition_time()?);
        self.0.command(
            cmd_ep(&ctx),
            Cmd::ColorTemp {
                mireds: r.color_temperature_mireds()?,
                transition_ds: t,
            },
        )
    }

    fn handle_step_color_temperature(
        &self,
        ctx: impl InvokeContext,
        r: cc::StepColorTemperatureRequest<'_>,
    ) -> Result<(), Error> {
        let t = Some(r.transition_time()?);
        self.ct_by(
            cmd_ep(&ctx),
            r.step_mode()? == cc::StepModeEnum::Up,
            r.step_size()?,
            t,
        )
    }

    fn handle_move_color_temperature(
        &self,
        ctx: impl InvokeContext,
        r: cc::MoveColorTemperatureRequest<'_>,
    ) -> Result<(), Error> {
        let up = match r.move_mode()? {
            cc::MoveModeEnum::Up => true,
            cc::MoveModeEnum::Down => false,
            // Stop.
            _ => return Ok(()),
        };
        self.ct_by(cmd_ep(&ctx), up, u16::MAX, None)
    }

    fn handle_move_to_color(
        &self,
        ctx: impl InvokeContext,
        r: cc::MoveToColorRequest<'_>,
    ) -> Result<(), Error> {
        let t = Some(r.transition_time()?);
        self.0.command(
            cmd_ep(&ctx),
            Cmd::Xy {
                x: r.color_x()?,
                y: r.color_y()?,
                transition_ds: t,
            },
        )
    }

    fn handle_move_color(
        &self,
        _ctx: impl InvokeContext,
        _r: cc::MoveColorRequest<'_>,
    ) -> Result<(), Error> {
        Ok(())
    }

    fn handle_step_color(
        &self,
        ctx: impl InvokeContext,
        r: cc::StepColorRequest<'_>,
    ) -> Result<(), Error> {
        let ep = cmd_ep(&ctx);
        let (x, y) = self.ep(ep, |e| {
            (e.vals.x.unwrap_or(0x616B), e.vals.y.unwrap_or(0x607D))
        })?;
        let x = (i32::from(x) + i32::from(r.step_x()?)).clamp(0, 0xFEFF) as u16;
        let y = (i32::from(y) + i32::from(r.step_y()?)).clamp(0, 0xFEFF) as u16;
        self.0.command(
            ep,
            Cmd::Xy {
                x,
                y,
                transition_ds: Some(r.transition_time()?),
            },
        )
    }

    fn handle_stop_move_step(
        &self,
        _ctx: impl InvokeContext,
        _r: cc::StopMoveStepRequest<'_>,
    ) -> Result<(), Error> {
        Ok(())
    }

    fn handle_move_to_hue(
        &self,
        _ctx: impl InvokeContext,
        _r: cc::MoveToHueRequest<'_>,
    ) -> Result<(), Error> {
        not_here()
    }

    fn handle_move_hue(
        &self,
        _ctx: impl InvokeContext,
        _r: cc::MoveHueRequest<'_>,
    ) -> Result<(), Error> {
        not_here()
    }

    fn handle_step_hue(
        &self,
        _ctx: impl InvokeContext,
        _r: cc::StepHueRequest<'_>,
    ) -> Result<(), Error> {
        not_here()
    }

    fn handle_move_to_saturation(
        &self,
        _ctx: impl InvokeContext,
        _r: cc::MoveToSaturationRequest<'_>,
    ) -> Result<(), Error> {
        not_here()
    }

    fn handle_move_saturation(
        &self,
        _ctx: impl InvokeContext,
        _r: cc::MoveSaturationRequest<'_>,
    ) -> Result<(), Error> {
        not_here()
    }

    fn handle_step_saturation(
        &self,
        _ctx: impl InvokeContext,
        _r: cc::StepSaturationRequest<'_>,
    ) -> Result<(), Error> {
        not_here()
    }

    fn handle_move_to_hue_and_saturation(
        &self,
        _ctx: impl InvokeContext,
        _r: cc::MoveToHueAndSaturationRequest<'_>,
    ) -> Result<(), Error> {
        not_here()
    }

    fn handle_enhanced_move_to_hue(
        &self,
        _ctx: impl InvokeContext,
        _r: cc::EnhancedMoveToHueRequest<'_>,
    ) -> Result<(), Error> {
        not_here()
    }

    fn handle_enhanced_move_hue(
        &self,
        _ctx: impl InvokeContext,
        _r: cc::EnhancedMoveHueRequest<'_>,
    ) -> Result<(), Error> {
        not_here()
    }

    fn handle_enhanced_step_hue(
        &self,
        _ctx: impl InvokeContext,
        _r: cc::EnhancedStepHueRequest<'_>,
    ) -> Result<(), Error> {
        not_here()
    }

    fn handle_enhanced_move_to_hue_and_saturation(
        &self,
        _ctx: impl InvokeContext,
        _r: cc::EnhancedMoveToHueAndSaturationRequest<'_>,
    ) -> Result<(), Error> {
        not_here()
    }

    fn handle_color_loop_set(
        &self,
        _ctx: impl InvokeContext,
        _r: cc::ColorLoopSetRequest<'_>,
    ) -> Result<(), Error> {
        not_here()
    }
}

macro_rules! measurement {
    ($m:ident, $dv:ident, $c:expr, $t:ty, $v:ident, $min:expr, $max:expr) => {
        impl<H: HubSide> $m::ClusterHandler for Handlers<'_, H> {
            const CLUSTER: Cluster<'static> = $c;
            dataver!($dv);

            fn measured_value(&self, ctx: impl ReadContext) -> Result<Nullable<$t>, Error> {
                self.ep(ep_of(&ctx), |e| null(e.vals.$v))
            }

            fn min_measured_value(&self, _ctx: impl ReadContext) -> Result<Nullable<$t>, Error> {
                Ok(null($min))
            }

            fn max_measured_value(&self, _ctx: impl ReadContext) -> Result<Nullable<$t>, Error> {
                Ok(null($max))
            }
        }
    };
}

measurement!(
    tm,
    temp,
    TEMP_CLUSTER,
    i16,
    temperature,
    None::<i16>,
    None::<i16>
);
measurement!(
    rhm,
    hum,
    HUM_CLUSTER,
    u16,
    humidity,
    Some(0u16),
    Some(10000u16)
);
measurement!(
    ill,
    lux,
    LUX_CLUSTER,
    u16,
    illuminance,
    None::<u16>,
    None::<u16>
);
measurement!(
    prm,
    press,
    PRESS_CLUSTER,
    i16,
    pressure,
    None::<i16>,
    None::<i16>
);

impl<H: HubSide> occ::ClusterHandler for Handlers<'_, H> {
    const CLUSTER: Cluster<'static> = OCC_CLUSTER;
    dataver!(occ);

    fn occupancy(&self, ctx: impl ReadContext) -> Result<occ::OccupancyBitmap, Error> {
        self.ep(ep_of(&ctx), |e| {
            if e.vals.occupied == Some(true) {
                occ::OccupancyBitmap::OCCUPIED
            } else {
                occ::OccupancyBitmap::empty()
            }
        })
    }

    fn occupancy_sensor_type(
        &self,
        _ctx: impl ReadContext,
    ) -> Result<occ::OccupancySensorTypeEnum, Error> {
        Ok(occ::OccupancySensorTypeEnum::PIR)
    }

    fn occupancy_sensor_type_bitmap(
        &self,
        _ctx: impl ReadContext,
    ) -> Result<occ::OccupancySensorTypeBitmap, Error> {
        Ok(occ::OccupancySensorTypeBitmap::PIR)
    }
}

impl<H: HubSide> bst::ClusterHandler for Handlers<'_, H> {
    const CLUSTER: Cluster<'static> = BSTATE_CLUSTER;
    dataver!(bstate);

    fn state_value(&self, ctx: impl ReadContext) -> Result<bool, Error> {
        self.ep(ep_of(&ctx), |e| e.vals.state.unwrap_or(false))
    }
}

impl<H: HubSide> ps::ClusterHandler for Handlers<'_, H> {
    const CLUSTER: Cluster<'static> = POWER_CLUSTER;
    dataver!(power);

    fn status(&self, _ctx: impl ReadContext) -> Result<ps::PowerSourceStatusEnum, Error> {
        Ok(ps::PowerSourceStatusEnum::Active)
    }

    fn order(&self, _ctx: impl ReadContext) -> Result<u8, Error> {
        Ok(0)
    }

    fn description<P: TLVBuilderParent>(
        &self,
        _ctx: impl ReadContext,
        b: Utf8StrBuilder<P>,
    ) -> Result<P, Error> {
        Ok(b.set("Battery")?)
    }

    fn bat_percent_remaining(&self, ctx: impl ReadContext) -> Result<Nullable<u8>, Error> {
        self.ep(ep_of(&ctx), |e| null(e.vals.battery))
    }

    fn bat_charge_level(&self, ctx: impl ReadContext) -> Result<ps::BatChargeLevelEnum, Error> {
        // Half percents: below 15 % critical, below 30 % a warning.
        self.ep(ep_of(&ctx), |e| match e.vals.battery {
            Some(b) if b < 30 => ps::BatChargeLevelEnum::Critical,
            Some(b) if b < 60 => ps::BatChargeLevelEnum::Warning,
            _ => ps::BatChargeLevelEnum::OK,
        })
    }

    fn bat_replacement_needed(&self, ctx: impl ReadContext) -> Result<bool, Error> {
        self.ep(ep_of(&ctx), |e| e.vals.battery.is_some_and(|b| b < 30))
    }

    fn bat_replaceability(
        &self,
        _ctx: impl ReadContext,
    ) -> Result<ps::BatReplaceabilityEnum, Error> {
        Ok(ps::BatReplaceabilityEnum::UserReplaceable)
    }

    fn bat_replacement_description<P: TLVBuilderParent>(
        &self,
        _ctx: impl ReadContext,
        b: Utf8StrBuilder<P>,
    ) -> Result<P, Error> {
        Ok(b.set("")?)
    }

    fn bat_quantity(&self, _ctx: impl ReadContext) -> Result<u8, Error> {
        Ok(1)
    }

    fn endpoint_list<P: TLVBuilderParent>(
        &self,
        ctx: impl ReadContext,
        builder: ArrayAttributeRead<ToTLVArrayBuilder<P, EndptId>, ToTLVBuilder<P, EndptId>>,
    ) -> Result<P, Error> {
        let ep = ep_of(&ctx);
        let mut ids = vec![ep];
        ids.extend(self.ep(ep, |e| e.children.clone())?);
        u16_list(&ids, builder)
    }
}

impl<H: HubSide> Handlers<'_, H> {
    fn vals<R>(&self, ep: EndptId, f: impl FnOnce(&Vals) -> R) -> Result<R, Error> {
        self.0.with_ep(ep, |e| f(&e.vals))
    }

    fn variant(&self, ep: EndptId, cluster: u32) -> Result<u8, Error> {
        self.0.with_ep(ep, |e| e.group.variant(cluster))
    }

    /// A command from a write: the endpoint the attribute is on.
    fn write_cmd(&self, ctx: &impl WriteContext, cmd: Cmd) -> Result<(), Error> {
        self.0.command(ctx.attr().endpoint_id, cmd)?;
        ctx.notify_changed();
        Ok(())
    }
}

impl<H: HubSide> wc::ClusterHandler for Handlers<'_, H> {
    const CLUSTER: Cluster<'static> = WC_LIFT_TILT;
    dataver!(cover);

    fn r#type(&self, ctx: impl ReadContext) -> Result<wc::Type, Error> {
        Ok(match self.variant(ep_of(&ctx), cl::WINDOW_COVERING)? {
            2 => wc::Type::TiltBlindTiltOnly,
            3 => wc::Type::TiltBlindLiftAndTilt,
            _ => wc::Type::RollerShade,
        })
    }

    fn config_status(&self, ctx: impl ReadContext) -> Result<wc::ConfigStatus, Error> {
        let v = self.variant(ep_of(&ctx), cl::WINDOW_COVERING)?;
        let mut s = wc::ConfigStatus::OPERATIONAL | wc::ConfigStatus::ONLINE_RESERVED;
        if v & 1 != 0 {
            s |= wc::ConfigStatus::LIFT_POSITION_AWARE;
        }
        if v & 2 != 0 {
            s |= wc::ConfigStatus::TILT_POSITION_AWARE;
        }
        Ok(s)
    }

    fn operational_status(&self, ctx: impl ReadContext) -> Result<wc::OperationalStatus, Error> {
        self.vals(ep_of(&ctx), |v| {
            wc::OperationalStatus::from_bits_retain(v.moving)
        })
    }

    fn end_product_type(&self, ctx: impl ReadContext) -> Result<wc::EndProductType, Error> {
        Ok(match self.variant(ep_of(&ctx), cl::WINDOW_COVERING)? {
            2 | 3 => wc::EndProductType::InteriorBlind,
            _ => wc::EndProductType::RollerShade,
        })
    }

    fn mode(&self, _ctx: impl ReadContext) -> Result<wc::Mode, Error> {
        Ok(wc::Mode::empty())
    }

    fn set_mode(&self, ctx: impl WriteContext, _value: wc::Mode) -> Result<(), Error> {
        ignore_write(&ctx)
    }

    fn current_position_lift_percent_100_ths(
        &self,
        ctx: impl ReadContext,
    ) -> Result<Nullable<u16>, Error> {
        self.vals(ep_of(&ctx), |v| null(v.lift))
    }

    fn target_position_lift_percent_100_ths(
        &self,
        ctx: impl ReadContext,
    ) -> Result<Nullable<u16>, Error> {
        self.vals(ep_of(&ctx), |v| null(v.lift_target.or(v.lift)))
    }

    fn current_position_tilt_percent_100_ths(
        &self,
        ctx: impl ReadContext,
    ) -> Result<Nullable<u16>, Error> {
        self.vals(ep_of(&ctx), |v| null(v.tilt))
    }

    fn target_position_tilt_percent_100_ths(
        &self,
        ctx: impl ReadContext,
    ) -> Result<Nullable<u16>, Error> {
        self.vals(ep_of(&ctx), |v| null(v.tilt_target.or(v.tilt)))
    }

    fn handle_up_or_open(&self, ctx: impl InvokeContext) -> Result<(), Error> {
        self.0.command(cmd_ep(&ctx), Cmd::CoverOpen)
    }

    fn handle_down_or_close(&self, ctx: impl InvokeContext) -> Result<(), Error> {
        self.0.command(cmd_ep(&ctx), Cmd::CoverClose)
    }

    fn handle_stop_motion(&self, ctx: impl InvokeContext) -> Result<(), Error> {
        self.0.command(cmd_ep(&ctx), Cmd::CoverStop)
    }

    fn handle_go_to_lift_value(
        &self,
        _ctx: impl InvokeContext,
        _r: wc::GoToLiftValueRequest<'_>,
    ) -> Result<(), Error> {
        not_here()
    }

    fn handle_go_to_lift_percentage(
        &self,
        ctx: impl InvokeContext,
        r: wc::GoToLiftPercentageRequest<'_>,
    ) -> Result<(), Error> {
        let p = r.lift_percent_100_ths_value()?;
        if p > 10000 {
            return Err(ErrorCode::ConstraintError.into());
        }
        self.0.command(cmd_ep(&ctx), Cmd::CoverLift(p))
    }

    fn handle_go_to_tilt_value(
        &self,
        _ctx: impl InvokeContext,
        _r: wc::GoToTiltValueRequest<'_>,
    ) -> Result<(), Error> {
        not_here()
    }

    fn handle_go_to_tilt_percentage(
        &self,
        ctx: impl InvokeContext,
        r: wc::GoToTiltPercentageRequest<'_>,
    ) -> Result<(), Error> {
        let p = r.tilt_percent_100_ths_value()?;
        if p > 10000 {
            return Err(ErrorCode::ConstraintError.into());
        }
        self.0.command(cmd_ep(&ctx), Cmd::CoverTilt(p))
    }
}

/// Matter's SystemMode from its number.
fn system_mode_enum(m: u8) -> ts::SystemModeEnum {
    use ts::SystemModeEnum as M;
    match m {
        1 => M::Auto,
        3 => M::Cool,
        4 => M::Heat,
        5 => M::EmergencyHeat,
        6 => M::Precooling,
        7 => M::FanOnly,
        8 => M::Dry,
        9 => M::Sleep,
        _ => M::Off,
    }
}

impl<H: HubSide> Handlers<'_, H> {
    fn sp_limit(&self, ctx: &impl ReadContext, max: bool) -> Result<i16, Error> {
        self.vals(ep_of(ctx), |v| {
            let (lo, hi) = v.setpoint_limits();
            if max { hi } else { lo }
        })
    }
}

impl<H: HubSide> ts::ClusterHandler for Handlers<'_, H> {
    const CLUSTER: Cluster<'static> = THERMO_HEAT_COOL;
    dataver!(thermo);

    fn local_temperature(&self, ctx: impl ReadContext) -> Result<Nullable<i16>, Error> {
        self.vals(ep_of(&ctx), |v| null(v.local_temp))
    }

    fn control_sequence_of_operation(
        &self,
        ctx: impl ReadContext,
    ) -> Result<ts::ControlSequenceOfOperationEnum, Error> {
        use ts::ControlSequenceOfOperationEnum as S;
        Ok(match self.variant(ep_of(&ctx), cl::THERMOSTAT)? {
            2 => S::CoolingOnly,
            3 => S::CoolingAndHeating,
            _ => S::HeatingOnly,
        })
    }

    fn system_mode(&self, ctx: impl ReadContext) -> Result<ts::SystemModeEnum, Error> {
        self.vals(ep_of(&ctx), |v| {
            system_mode_enum(v.system_mode.unwrap_or(0))
        })
    }

    fn thermostat_running_state(
        &self,
        ctx: impl ReadContext,
    ) -> Result<ts::RelayStateBitmap, Error> {
        self.vals(ep_of(&ctx), |v| {
            ts::RelayStateBitmap::from_bits_retain(v.running)
        })
    }

    fn occupied_heating_setpoint(&self, ctx: impl ReadContext) -> Result<i16, Error> {
        self.vals(ep_of(&ctx), |v| v.heat_sp.unwrap_or(2000))
    }

    fn occupied_cooling_setpoint(&self, ctx: impl ReadContext) -> Result<i16, Error> {
        self.vals(ep_of(&ctx), |v| v.cool_sp.unwrap_or(2600))
    }

    fn abs_min_heat_setpoint_limit(&self, ctx: impl ReadContext) -> Result<i16, Error> {
        self.sp_limit(&ctx, false)
    }

    fn abs_max_heat_setpoint_limit(&self, ctx: impl ReadContext) -> Result<i16, Error> {
        self.sp_limit(&ctx, true)
    }

    fn min_heat_setpoint_limit(&self, ctx: impl ReadContext) -> Result<i16, Error> {
        self.sp_limit(&ctx, false)
    }

    fn max_heat_setpoint_limit(&self, ctx: impl ReadContext) -> Result<i16, Error> {
        self.sp_limit(&ctx, true)
    }

    fn abs_min_cool_setpoint_limit(&self, ctx: impl ReadContext) -> Result<i16, Error> {
        self.sp_limit(&ctx, false)
    }

    fn abs_max_cool_setpoint_limit(&self, ctx: impl ReadContext) -> Result<i16, Error> {
        self.sp_limit(&ctx, true)
    }

    fn min_cool_setpoint_limit(&self, ctx: impl ReadContext) -> Result<i16, Error> {
        self.sp_limit(&ctx, false)
    }

    fn max_cool_setpoint_limit(&self, ctx: impl ReadContext) -> Result<i16, Error> {
        self.sp_limit(&ctx, true)
    }

    fn set_control_sequence_of_operation(
        &self,
        ctx: impl WriteContext,
        _value: ts::ControlSequenceOfOperationEnum,
    ) -> Result<(), Error> {
        ignore_write(&ctx)
    }

    fn set_system_mode(
        &self,
        ctx: impl WriteContext,
        value: ts::SystemModeEnum,
    ) -> Result<(), Error> {
        self.write_cmd(&ctx, Cmd::SystemMode(value as u8))
    }

    fn set_occupied_heating_setpoint(
        &self,
        ctx: impl WriteContext,
        value: i16,
    ) -> Result<(), Error> {
        self.write_cmd(&ctx, Cmd::Setpoint { cool: false, value })
    }

    fn set_occupied_cooling_setpoint(
        &self,
        ctx: impl WriteContext,
        value: i16,
    ) -> Result<(), Error> {
        self.write_cmd(&ctx, Cmd::Setpoint { cool: true, value })
    }

    fn handle_setpoint_raise_lower(
        &self,
        ctx: impl InvokeContext,
        r: ts::SetpointRaiseLowerRequest<'_>,
    ) -> Result<(), Error> {
        let ep = cmd_ep(&ctx);
        let cool = matches!(r.mode()?, ts::SetpointRaiseLowerModeEnum::Cool);
        let (cur, (lo, hi)) = self.vals(ep, |v| {
            (
                if cool { v.cool_sp } else { v.heat_sp },
                v.setpoint_limits(),
            )
        })?;
        // A step past a limit stops at it.
        let value = cur
            .unwrap_or(2000)
            .saturating_add(i16::from(r.amount()?) * 10)
            .clamp(lo, hi);
        self.0.command(ep, Cmd::Setpoint { cool, value })
    }

    fn handle_set_weekly_schedule(
        &self,
        _ctx: impl InvokeContext,
        _r: ts::SetWeeklyScheduleRequest<'_>,
    ) -> Result<(), Error> {
        not_here()
    }

    fn handle_get_weekly_schedule<P: TLVBuilderParent>(
        &self,
        _ctx: impl InvokeContext,
        _r: ts::GetWeeklyScheduleRequest<'_>,
        _response: ts::GetWeeklyScheduleResponseBuilder<P>,
    ) -> Result<P, Error> {
        Err(ErrorCode::CommandNotFound.into())
    }

    fn handle_clear_weekly_schedule(&self, _ctx: impl InvokeContext) -> Result<(), Error> {
        not_here()
    }

    fn handle_set_active_schedule_request(
        &self,
        _ctx: impl InvokeContext,
        _r: ts::SetActiveScheduleRequestRequest<'_>,
    ) -> Result<(), Error> {
        not_here()
    }

    fn handle_set_active_preset_request(
        &self,
        _ctx: impl InvokeContext,
        _r: ts::SetActivePresetRequestRequest<'_>,
    ) -> Result<(), Error> {
        not_here()
    }

    fn handle_add_thermostat_suggestion<P: TLVBuilderParent>(
        &self,
        _ctx: impl InvokeContext,
        _r: ts::AddThermostatSuggestionRequest<'_>,
        _response: ts::AddThermostatSuggestionResponseBuilder<P>,
    ) -> Result<P, Error> {
        Err(ErrorCode::CommandNotFound.into())
    }

    fn handle_remove_thermostat_suggestion(
        &self,
        _ctx: impl InvokeContext,
        _r: ts::RemoveThermostatSuggestionRequest<'_>,
    ) -> Result<(), Error> {
        not_here()
    }

    fn handle_atomic_request<P: TLVBuilderParent>(
        &self,
        _ctx: impl InvokeContext,
        _r: ts::AtomicRequestRequest<'_>,
        _response: ts::AtomicResponseBuilder<P>,
    ) -> Result<P, Error> {
        Err(ErrorCode::CommandNotFound.into())
    }
}

impl<H: HubSide> dl::ClusterHandler for Handlers<'_, H> {
    const CLUSTER: Cluster<'static> = LOCK_CLUSTER;
    dataver!(lock);

    fn lock_state(&self, ctx: impl ReadContext) -> Result<Nullable<dl::DlLockState>, Error> {
        self.vals(ep_of(&ctx), |v| {
            null(v.lock.map(|l| match l {
                1 => dl::DlLockState::Locked,
                2 => dl::DlLockState::Unlocked,
                3 => dl::DlLockState::Unlatched,
                _ => dl::DlLockState::NotFullyLocked,
            }))
        })
    }

    fn lock_type(&self, _ctx: impl ReadContext) -> Result<dl::DlLockType, Error> {
        Ok(dl::DlLockType::DeadBolt)
    }

    fn actuator_enabled(&self, _ctx: impl ReadContext) -> Result<bool, Error> {
        Ok(true)
    }

    fn operating_mode(&self, _ctx: impl ReadContext) -> Result<dl::OperatingModeEnum, Error> {
        Ok(dl::OperatingModeEnum::Normal)
    }

    fn supported_operating_modes(
        &self,
        _ctx: impl ReadContext,
    ) -> Result<dl::DlSupportedOperatingModes, Error> {
        // A bit set is a mode NOT supported: Normal and Vacation (mandatory).
        Ok(dl::DlSupportedOperatingModes::from_bits_retain(0xFFFC))
    }

    fn set_operating_mode(
        &self,
        ctx: impl WriteContext,
        _value: dl::OperatingModeEnum,
    ) -> Result<(), Error> {
        ignore_write(&ctx)
    }

    fn handle_lock_door(
        &self,
        ctx: impl InvokeContext,
        _r: dl::LockDoorRequest<'_>,
    ) -> Result<(), Error> {
        self.0.command(cmd_ep(&ctx), Cmd::Lock(true))
    }

    fn handle_unlock_door(
        &self,
        ctx: impl InvokeContext,
        _r: dl::UnlockDoorRequest<'_>,
    ) -> Result<(), Error> {
        self.0.command(cmd_ep(&ctx), Cmd::Lock(false))
    }

    fn handle_unlock_with_timeout(
        &self,
        _ctx: impl InvokeContext,
        _r: dl::UnlockWithTimeoutRequest<'_>,
    ) -> Result<(), Error> {
        not_here()
    }

    fn handle_set_week_day_schedule(
        &self,
        _ctx: impl InvokeContext,
        _r: dl::SetWeekDayScheduleRequest<'_>,
    ) -> Result<(), Error> {
        not_here()
    }

    fn handle_get_week_day_schedule<P: TLVBuilderParent>(
        &self,
        _ctx: impl InvokeContext,
        _r: dl::GetWeekDayScheduleRequest<'_>,
        _response: dl::GetWeekDayScheduleResponseBuilder<P>,
    ) -> Result<P, Error> {
        Err(ErrorCode::CommandNotFound.into())
    }

    fn handle_clear_week_day_schedule(
        &self,
        _ctx: impl InvokeContext,
        _r: dl::ClearWeekDayScheduleRequest<'_>,
    ) -> Result<(), Error> {
        not_here()
    }

    fn handle_set_year_day_schedule(
        &self,
        _ctx: impl InvokeContext,
        _r: dl::SetYearDayScheduleRequest<'_>,
    ) -> Result<(), Error> {
        not_here()
    }

    fn handle_get_year_day_schedule<P: TLVBuilderParent>(
        &self,
        _ctx: impl InvokeContext,
        _r: dl::GetYearDayScheduleRequest<'_>,
        _response: dl::GetYearDayScheduleResponseBuilder<P>,
    ) -> Result<P, Error> {
        Err(ErrorCode::CommandNotFound.into())
    }

    fn handle_clear_year_day_schedule(
        &self,
        _ctx: impl InvokeContext,
        _r: dl::ClearYearDayScheduleRequest<'_>,
    ) -> Result<(), Error> {
        not_here()
    }

    fn handle_set_holiday_schedule(
        &self,
        _ctx: impl InvokeContext,
        _r: dl::SetHolidayScheduleRequest<'_>,
    ) -> Result<(), Error> {
        not_here()
    }

    fn handle_get_holiday_schedule<P: TLVBuilderParent>(
        &self,
        _ctx: impl InvokeContext,
        _r: dl::GetHolidayScheduleRequest<'_>,
        _response: dl::GetHolidayScheduleResponseBuilder<P>,
    ) -> Result<P, Error> {
        Err(ErrorCode::CommandNotFound.into())
    }

    fn handle_clear_holiday_schedule(
        &self,
        _ctx: impl InvokeContext,
        _r: dl::ClearHolidayScheduleRequest<'_>,
    ) -> Result<(), Error> {
        not_here()
    }

    fn handle_set_user(
        &self,
        _ctx: impl InvokeContext,
        _r: dl::SetUserRequest<'_>,
    ) -> Result<(), Error> {
        not_here()
    }

    fn handle_get_user<P: TLVBuilderParent>(
        &self,
        _ctx: impl InvokeContext,
        _r: dl::GetUserRequest<'_>,
        _response: dl::GetUserResponseBuilder<P>,
    ) -> Result<P, Error> {
        Err(ErrorCode::CommandNotFound.into())
    }

    fn handle_clear_user(
        &self,
        _ctx: impl InvokeContext,
        _r: dl::ClearUserRequest<'_>,
    ) -> Result<(), Error> {
        not_here()
    }

    fn handle_set_credential<P: TLVBuilderParent>(
        &self,
        _ctx: impl InvokeContext,
        _r: dl::SetCredentialRequest<'_>,
        _response: dl::SetCredentialResponseBuilder<P>,
    ) -> Result<P, Error> {
        Err(ErrorCode::CommandNotFound.into())
    }

    fn handle_get_credential_status<P: TLVBuilderParent>(
        &self,
        _ctx: impl InvokeContext,
        _r: dl::GetCredentialStatusRequest<'_>,
        _response: dl::GetCredentialStatusResponseBuilder<P>,
    ) -> Result<P, Error> {
        Err(ErrorCode::CommandNotFound.into())
    }

    fn handle_clear_credential(
        &self,
        _ctx: impl InvokeContext,
        _r: dl::ClearCredentialRequest<'_>,
    ) -> Result<(), Error> {
        not_here()
    }

    fn handle_unbolt_door(
        &self,
        _ctx: impl InvokeContext,
        _r: dl::UnboltDoorRequest<'_>,
    ) -> Result<(), Error> {
        not_here()
    }

    fn handle_set_aliro_reader_config(
        &self,
        _ctx: impl InvokeContext,
        _r: dl::SetAliroReaderConfigRequest<'_>,
    ) -> Result<(), Error> {
        not_here()
    }

    fn handle_clear_aliro_reader_config(&self, _ctx: impl InvokeContext) -> Result<(), Error> {
        not_here()
    }
}

impl<H: HubSide> fc::ClusterHandler for Handlers<'_, H> {
    const CLUSTER: Cluster<'static> = FAN_CLUSTER;
    dataver!(fan);

    fn fan_mode(&self, ctx: impl ReadContext) -> Result<fc::FanModeEnum, Error> {
        use fc::FanModeEnum as M;
        self.vals(ep_of(&ctx), |v| match v.fan_mode.unwrap_or(0) {
            1 => M::Low,
            2 => M::Medium,
            3 => M::High,
            4 => M::On,
            5 => M::Auto,
            6 => M::Smart,
            _ => M::Off,
        })
    }

    fn fan_mode_sequence(&self, _ctx: impl ReadContext) -> Result<fc::FanModeSequenceEnum, Error> {
        Ok(fc::FanModeSequenceEnum::OffLowMedHigh)
    }

    fn percent_setting(&self, ctx: impl ReadContext) -> Result<Nullable<u8>, Error> {
        self.vals(ep_of(&ctx), |v| null(v.fan_pct))
    }

    fn percent_current(&self, ctx: impl ReadContext) -> Result<u8, Error> {
        self.vals(ep_of(&ctx), |v| v.fan_pct.unwrap_or(0))
    }

    fn set_fan_mode(&self, ctx: impl WriteContext, value: fc::FanModeEnum) -> Result<(), Error> {
        self.write_cmd(&ctx, Cmd::FanMode(value as u8))
    }

    fn set_percent_setting(
        &self,
        ctx: impl WriteContext,
        value: Nullable<u8>,
    ) -> Result<(), Error> {
        match value.into_option() {
            Some(p) if p <= 100 => self.write_cmd(&ctx, Cmd::FanPercent(p)),
            Some(_) => Err(ErrorCode::ConstraintError.into()),
            None => ignore_write(&ctx),
        }
    }

    fn handle_step(&self, _ctx: impl InvokeContext, _r: fc::StepRequest<'_>) -> Result<(), Error> {
        not_here()
    }
}

impl<H: HubSide> vcc::ClusterHandler for Handlers<'_, H> {
    const CLUSTER: Cluster<'static> = VALVE_LEVEL;
    dataver!(valve);

    fn open_duration(&self, _ctx: impl ReadContext) -> Result<Nullable<u32>, Error> {
        Ok(Nullable::none())
    }

    fn default_open_duration(&self, _ctx: impl ReadContext) -> Result<Nullable<u32>, Error> {
        Ok(Nullable::none())
    }

    fn remaining_duration(&self, _ctx: impl ReadContext) -> Result<Nullable<u32>, Error> {
        Ok(Nullable::none())
    }

    fn current_state(&self, ctx: impl ReadContext) -> Result<Nullable<vcc::ValveStateEnum>, Error> {
        self.vals(ep_of(&ctx), |v| null(v.valve.map(valve_state)))
    }

    fn target_state(&self, ctx: impl ReadContext) -> Result<Nullable<vcc::ValveStateEnum>, Error> {
        self.vals(ep_of(&ctx), |v| null(v.valve.map(valve_state)))
    }

    fn current_level(&self, ctx: impl ReadContext) -> Result<Nullable<u8>, Error> {
        self.vals(ep_of(&ctx), |v| null(v.valve_level))
    }

    fn target_level(&self, ctx: impl ReadContext) -> Result<Nullable<u8>, Error> {
        self.vals(ep_of(&ctx), |v| null(v.valve_level))
    }

    fn set_default_open_duration(
        &self,
        ctx: impl WriteContext,
        _value: Nullable<u32>,
    ) -> Result<(), Error> {
        ignore_write(&ctx)
    }

    fn handle_open(&self, ctx: impl InvokeContext, r: vcc::OpenRequest<'_>) -> Result<(), Error> {
        let level = r.target_level()?;
        if level.is_some_and(|l| l > 100) {
            return Err(ErrorCode::ConstraintError.into());
        }
        self.0
            .command(cmd_ep(&ctx), Cmd::Valve { open: true, level })
    }

    fn handle_close(&self, ctx: impl InvokeContext) -> Result<(), Error> {
        self.0.command(
            cmd_ep(&ctx),
            Cmd::Valve {
                open: false,
                level: None,
            },
        )
    }
}

fn valve_state(v: u8) -> vcc::ValveStateEnum {
    match v {
        1 => vcc::ValveStateEnum::Open,
        2 => vcc::ValveStateEnum::Transitioning,
        _ => vcc::ValveStateEnum::Closed,
    }
}

/// One accuracy entry: the measurement type, its range, ±5 %.
fn accuracy<P: TLVBuilderParent>(
    b: globals::MeasurementAccuracyStructBuilder<P>,
    t: globals::MeasurementTypeEnum,
    min: i64,
    max: i64,
) -> Result<P, Error> {
    b.measurement_type(t)?
        .measured(true)?
        .min_measured_value(min)?
        .max_measured_value(max)?
        .accuracy_ranges()?
        .push()?
        .range_min(min)?
        .range_max(max)?
        .percent_max(Some(500))?
        .percent_min(None)?
        .percent_typical(None)?
        .fixed_max(None)?
        .fixed_min(None)?
        .fixed_typical(None)?
        .end()?
        .end()?
        .end()
}

/// The electrical measurements and their ranges (mW, mV, mA).
const EPM_TYPES: [(globals::MeasurementTypeEnum, i64, i64); 3] = [
    (
        globals::MeasurementTypeEnum::ActivePower,
        -1_000_000_000,
        1_000_000_000,
    ),
    (globals::MeasurementTypeEnum::Voltage, 0, 1_000_000),
    (
        globals::MeasurementTypeEnum::ActiveCurrent,
        -100_000,
        100_000,
    ),
];

impl<H: HubSide> epm::ClusterHandler for Handlers<'_, H> {
    const CLUSTER: Cluster<'static> = EPM_CLUSTER;
    dataver!(epm);

    fn power_mode(&self, _ctx: impl ReadContext) -> Result<epm::PowerModeEnum, Error> {
        Ok(epm::PowerModeEnum::AC)
    }

    fn number_of_measurement_types(&self, _ctx: impl ReadContext) -> Result<u8, Error> {
        Ok(EPM_TYPES.len() as u8)
    }

    fn accuracy<P: TLVBuilderParent>(
        &self,
        _ctx: impl ReadContext,
        builder: ArrayAttributeRead<
            globals::MeasurementAccuracyStructArrayBuilder<P>,
            globals::MeasurementAccuracyStructBuilder<P>,
        >,
    ) -> Result<P, Error> {
        match builder {
            ArrayAttributeRead::ReadAll(mut b) => {
                for (t, min, max) in EPM_TYPES {
                    b = accuracy(b.push()?, t, min, max)?;
                }
                b.end()
            }
            ArrayAttributeRead::ReadOne(i, b) => {
                let (t, min, max) = *EPM_TYPES
                    .get(i as usize)
                    .ok_or(ErrorCode::ConstraintError)?;
                accuracy(b, t, min, max)
            }
            ArrayAttributeRead::ReadNone(b) => b.end(),
        }
    }

    fn voltage(&self, ctx: impl ReadContext) -> Result<Nullable<i64>, Error> {
        self.vals(ep_of(&ctx), |v| null(v.voltage))
    }

    fn active_current(&self, ctx: impl ReadContext) -> Result<Nullable<i64>, Error> {
        self.vals(ep_of(&ctx), |v| null(v.current))
    }

    fn active_power(&self, ctx: impl ReadContext) -> Result<Nullable<i64>, Error> {
        self.vals(ep_of(&ctx), |v| null(v.power))
    }
}

impl<H: HubSide> eem::ClusterHandler for Handlers<'_, H> {
    const CLUSTER: Cluster<'static> = EEM_CLUSTER;
    dataver!(eem);

    fn accuracy<P: TLVBuilderParent>(
        &self,
        _ctx: impl ReadContext,
        builder: globals::MeasurementAccuracyStructBuilder<P>,
    ) -> Result<P, Error> {
        accuracy(
            builder,
            globals::MeasurementTypeEnum::ElectricalEnergy,
            0,
            i64::MAX / 2,
        )
    }

    fn cumulative_energy_imported<P: TLVBuilderParent>(
        &self,
        ctx: impl ReadContext,
        builder: rs_matter::tlv::NullableBuilder<P, eem::EnergyMeasurementStructBuilder<P>>,
    ) -> Result<P, Error> {
        match self.vals(ep_of(&ctx), |v| v.energy)? {
            Some(e) => builder
                .non_null()?
                .energy(e)?
                .start_timestamp(None)?
                .end_timestamp(None)?
                .start_systime(None)?
                .end_systime(None)?
                .apparent_energy(None)?
                .reactive_energy(None)?
                .end(),
            None => Ok(builder.null()?),
        }
    }
}

impl<H: HubSide> pt::ClusterHandler for Handlers<'_, H> {
    const CLUSTER: Cluster<'static> = TOPO_CLUSTER;
    dataver!(topo);
}

/// Air quality from the concentrations measured (no index of its own):
/// PM2.5 by the US EPA's breakpoints, else CO2 by common indoor bands.
fn air_quality(v: &Vals) -> aq::AirQualityEnum {
    use aq::AirQualityEnum as Q;
    let band = |x: f32, lim: [f32; 5]| match lim.iter().position(|l| x <= *l) {
        Some(0) => Q::Good,
        Some(1) => Q::Fair,
        Some(2) => Q::Moderate,
        Some(3) => Q::Poor,
        Some(_) => Q::VeryPoor,
        None => Q::ExtremelyPoor,
    };
    if let Some((x, 4)) = v.gas(Gas::Pm25) {
        band(x, [12.0, 35.4, 55.4, 150.4, 250.4])
    } else if let Some((x, 0)) = v.gas(Gas::Co2) {
        band(x, [800.0, 1000.0, 1500.0, 2000.0, 5000.0])
    } else {
        Q::Unknown
    }
}

impl<H: HubSide> aq::ClusterHandler for Handlers<'_, H> {
    const CLUSTER: Cluster<'static> = AQ_CLUSTER;
    dataver!(aq);

    fn air_quality(&self, ctx: impl ReadContext) -> Result<aq::AirQualityEnum, Error> {
        self.vals(ep_of(&ctx), air_quality)
    }
}

fn unit_enum(u: u8) -> globals::MeasurementUnitEnum {
    use globals::MeasurementUnitEnum as U;
    match u {
        1 => U::PPB,
        2 => U::PPT,
        3 => U::MGM3,
        4 => U::UGM3,
        5 => U::NGM3,
        6 => U::PM3,
        7 => U::BQM3,
        _ => U::PPM,
    }
}

macro_rules! concentration {
    ($m:ident, $c:expr, $gas:expr) => {
        impl<H: HubSide> $m::ClusterHandler for Handlers<'_, H> {
            const CLUSTER: Cluster<'static> = $c;

            fn dataver(&self) -> u32 {
                self.0.dv.gas[$gas.index()].get()
            }

            fn dataver_changed(&self) {
                self.0.dv.gas[$gas.index()].changed();
            }

            fn measured_value(&self, ctx: impl ReadContext) -> Result<Nullable<f32>, Error> {
                self.vals(ep_of(&ctx), |v| null(v.gas($gas).map(|(x, _)| x)))
            }

            fn min_measured_value(&self, _ctx: impl ReadContext) -> Result<Nullable<f32>, Error> {
                Ok(Nullable::none())
            }

            fn max_measured_value(&self, _ctx: impl ReadContext) -> Result<Nullable<f32>, Error> {
                Ok(Nullable::none())
            }

            fn measurement_unit(
                &self,
                ctx: impl ReadContext,
            ) -> Result<globals::MeasurementUnitEnum, Error> {
                self.vals(ep_of(&ctx), |v| {
                    unit_enum(v.gas($gas).map_or(0, |(_, u)| u))
                })
            }

            fn measurement_medium(
                &self,
                _ctx: impl ReadContext,
            ) -> Result<globals::MeasurementMediumEnum, Error> {
                Ok(globals::MeasurementMediumEnum::Air)
            }
        }
    };
}

concentration!(co2m, CO2_CLUSTER, Gas::Co2);
concentration!(com, CO_CLUSTER, Gas::Co);
concentration!(no2m, NO2_CLUSTER, Gas::No2);
concentration!(o3m, O3_CLUSTER, Gas::Ozone);
concentration!(pm1m, PM1_CLUSTER, Gas::Pm1);
concentration!(pm25m, PM25_CLUSTER, Gas::Pm25);
concentration!(pm10m, PM10_CLUSTER, Gas::Pm10);
concentration!(tvocm, TVOC_CLUSTER, Gas::Tvoc);
concentration!(hchom, HCHO_CLUSTER, Gas::Formaldehyde);
concentration!(rnm, RADON_CLUSTER, Gas::Radon);

fn alarm(on: Option<bool>) -> sca::AlarmStateEnum {
    if on == Some(true) {
        sca::AlarmStateEnum::Critical
    } else {
        sca::AlarmStateEnum::Normal
    }
}

impl<H: HubSide> sca::ClusterHandler for Handlers<'_, H> {
    const CLUSTER: Cluster<'static> = SMOKE_CO_CLUSTER;
    dataver!(alarm);

    fn expressed_state(&self, ctx: impl ReadContext) -> Result<sca::ExpressedStateEnum, Error> {
        self.vals(ep_of(&ctx), |v| {
            if v.smoke == Some(true) {
                sca::ExpressedStateEnum::SmokeAlarm
            } else if v.co_alarm == Some(true) {
                sca::ExpressedStateEnum::COAlarm
            } else {
                sca::ExpressedStateEnum::Normal
            }
        })
    }

    fn smoke_state(&self, ctx: impl ReadContext) -> Result<sca::AlarmStateEnum, Error> {
        self.vals(ep_of(&ctx), |v| alarm(v.smoke))
    }

    fn co_state(&self, ctx: impl ReadContext) -> Result<sca::AlarmStateEnum, Error> {
        self.vals(ep_of(&ctx), |v| alarm(v.co_alarm))
    }

    fn battery_alert(&self, _ctx: impl ReadContext) -> Result<sca::AlarmStateEnum, Error> {
        Ok(sca::AlarmStateEnum::Normal)
    }

    fn test_in_progress(&self, _ctx: impl ReadContext) -> Result<bool, Error> {
        Ok(false)
    }

    fn hardware_fault_alert(&self, _ctx: impl ReadContext) -> Result<bool, Error> {
        Ok(false)
    }

    fn end_of_service_alert(&self, _ctx: impl ReadContext) -> Result<sca::EndOfServiceEnum, Error> {
        Ok(sca::EndOfServiceEnum::Normal)
    }

    fn handle_self_test_request(&self, _ctx: impl InvokeContext) -> Result<(), Error> {
        not_here()
    }
}

impl<H: HubSide> sw::ClusterHandler for Handlers<'_, H> {
    const CLUSTER: Cluster<'static> = SWITCH_CLUSTER;
    dataver!(switch);

    fn number_of_positions(&self, _ctx: impl ReadContext) -> Result<u8, Error> {
        Ok(2)
    }

    fn current_position(&self, _ctx: impl ReadContext) -> Result<u8, Error> {
        Ok(0)
    }
}

#[cfg(test)]
mod tests;
