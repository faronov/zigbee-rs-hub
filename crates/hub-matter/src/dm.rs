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

use rs_matter::dm::clusters::decl::{
    boolean_state as bst, bridged_device_basic_information as bdbi, color_control as cc,
    descriptor as desc, illuminance_measurement as ill, level_control as lc,
    occupancy_sensing as occ, on_off as oo, power_source as ps, pressure_measurement as prm,
    relative_humidity_measurement as rhm, temperature_measurement as tm,
};
use rs_matter::dm::endpoints::{self, ROOT_ENDPOINT_ID};
use rs_matter::dm::{
    ArrayAttributeRead, Async, Cluster, Dataver, DeviceType, EmptyHandler, Endpoint,
    HandlerContext, InvokeContext, Metadata, Node, ReadContext, WriteContext,
};
use rs_matter::error::{Error, ErrorCode};
use rs_matter::im::events::EVENT_DATA_TAG;
use rs_matter::im::{ClusterId, EndptId, EventPriority};
use rs_matter::tlv::{Nullable, TLVBuilderParent, ToTLVArrayBuilder, ToTLVBuilder, Utf8StrBuilder};
use rs_matter::utils::sync::Notification;
use rs_matter::utils::sync::blocking::raw::StdRawMutex;
use rs_matter::with;
use rs_matter_stack::MatterStack;
use rs_matter_stack::eth::Eth;

use crate::bridge::{Bridge, Change, Cmd, CmdError, Ep};
use crate::convert::clip;
use crate::map::cluster as cl;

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
            _ => return None,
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
pub type Stack<'a, const B: usize> = MatterStack<'a, B, Eth<()>>;

const ROOT: Endpoint<'static> = Stack::<0>::root_endpoint();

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

    /// The data model: metadata and handlers, for the stack's `run*`.
    pub fn data_model<'a>(
        &'a self,
        rand: impl rand_core::Rng + 'a,
    ) -> impl rs_matter::dm::DataModel + 'a {
        let h = Handlers(self);
        (
            Meta(self),
            EmptyHandler
                .chain(
                    |e, _| e == ROOT_ENDPOINT_ID,
                    Async(endpoints::root_handler(&(), rand)),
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
                // Never matched: its `run` is the pump.
                .chain(|_, _| false, Async(Pump(self))),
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
    fn turn(&self, ctx: &impl HandlerContext) {
        let changes = self.ingest();
        self.publish(changes, ctx);
        self.update_status(ctx);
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

    fn update_status(&self, ctx: &impl HandlerContext) {
        let fabrics = ctx.matter().with_state(|s| s.fabrics.iter().count());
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

    async fn pump(&self, ctx: impl HandlerContext) -> Result<(), Error> {
        loop {
            self.turn(&ctx);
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
/// Cluster IDs, the colour features, and their interned list.
type Clusters = (Vec<u32>, u8, &'static [Cluster<'static>]);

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
        let ids = e.clusters();
        let color = e
            .light()
            .map_or(0, |c| u8::from(c.ct.is_some()) | (u8::from(c.xy) << 1));
        if let Some((_, _, s)) = self.cls.iter().find(|(k, c, _)| *k == ids && *c == color) {
            return s;
        }
        let s: &'static [Cluster<'static>] = Box::leak(
            ids.iter()
                .filter_map(|&id| cluster_def(id, color))
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        );
        self.cls.push((ids, color, s));
        s
    }
}

const DESC_CLUSTER: Cluster<'static> = desc::FULL_CLUSTER
    .with_attrs(with!(required))
    .with_cmds(with!());

const BDBI_CLUSTER: Cluster<'static> = bdbi::FULL_CLUSTER
    .with_features(0)
    .with_attrs(with!(
        required;
        bdbi::AttributeId::VendorName
            | bdbi::AttributeId::ProductName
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

/// The metadata of cluster `id` (`color`: bit 0 colour temperature, bit 1
/// xy).
fn cluster_def(id: u32, color: u8) -> Option<Cluster<'static>> {
    Some(match id {
        cl::DESCRIPTOR => DESC_CLUSTER,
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
        _ => return None,
    })
}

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
pub struct Pump<'a, H>(&'a Dm<H>);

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
        self.0.pump(ctx)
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
            b.end()
        }
        ArrayAttributeRead::ReadOne(i, b) => {
            b.set(ids.get(i as usize).ok_or(ErrorCode::ConstraintError)?)
        }
        ArrayAttributeRead::ReadNone(b) => b.end(),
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
            b.end()
        }
        ArrayAttributeRead::ReadOne(i, b) => {
            b.set(ids.get(i as usize).ok_or(ErrorCode::ConstraintError)?)
        }
        ArrayAttributeRead::ReadNone(b) => b.end(),
    }
}

impl<H: HubSide> desc::ClusterHandler for Handlers<'_, H> {
    const CLUSTER: Cluster<'static> = DESC_CLUSTER;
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
}

impl<H: HubSide> bdbi::ClusterHandler for Handlers<'_, H> {
    const CLUSTER: Cluster<'static> = BDBI_CLUSTER;
    dataver!(bdbi);

    fn vendor_name<P: TLVBuilderParent>(
        &self,
        ctx: impl ReadContext,
        b: Utf8StrBuilder<P>,
    ) -> Result<P, Error> {
        b.set(&self.info(&ctx, 32, |i| &i.vendor)?)
    }

    fn product_name<P: TLVBuilderParent>(
        &self,
        ctx: impl ReadContext,
        b: Utf8StrBuilder<P>,
    ) -> Result<P, Error> {
        b.set(&self.info(&ctx, 32, |i| &i.product)?)
    }

    fn node_label<P: TLVBuilderParent>(
        &self,
        ctx: impl ReadContext,
        b: Utf8StrBuilder<P>,
    ) -> Result<P, Error> {
        b.set(&self.info(&ctx, 32, |i| &i.name)?)
    }

    fn software_version_string<P: TLVBuilderParent>(
        &self,
        ctx: impl ReadContext,
        b: Utf8StrBuilder<P>,
    ) -> Result<P, Error> {
        b.set(&self.info(&ctx, 64, |i| &i.sw)?)
    }

    fn serial_number<P: TLVBuilderParent>(
        &self,
        ctx: impl ReadContext,
        b: Utf8StrBuilder<P>,
    ) -> Result<P, Error> {
        b.set(&self.info(&ctx, 32, |i| &i.serial)?)
    }

    fn unique_id<P: TLVBuilderParent>(
        &self,
        ctx: impl ReadContext,
        b: Utf8StrBuilder<P>,
    ) -> Result<P, Error> {
        b.set(&self.info(&ctx, 32, |i| &i.unique_id)?)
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
        b.set("Battery")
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
        b.set("")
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

#[cfg(test)]
mod tests;
