//! The bridge as a service of the hub: its settings and onboarding data,
//! its trusted session on the hub's API, the `matter/*` requests, and the
//! stack's run loop (startup, run, the commissioning window and the
//! Matter side's factory reset on request).

use std::sync::Arc;
use std::sync::atomic::Ordering;

use embassy_futures::select::{Either, select};
use hub_app::{App, RequestHook, SessionSink};
use hub_devices::hub::ApiError;
use log::{info, warn};
use rs_matter::crypto::Crypto;
use rs_matter::dm::clusters::gen_diag::NetifDiag;
use rs_matter::dm::networks::NetChangeNotif;
use rs_matter::error::{Error, ErrorCode};
use rs_matter::persist::KvBlobStore;
use rs_matter::stack::eth::PreexistingEthernet;
use rs_matter::stack::mdns::Mdns;
use rs_matter::stack::net::NetStack;
use hub_devices::json;
use serde_json::Value as J;

use crate::dm::{Dm, HubSide, Link, Stack};
use crate::pairing::{SetupCode, qr_svg};

/// Test vendor and product IDs (Matter's development range): the
/// attestation is rs-matter's test DAC for 0xFFF1/0x8001. Development
/// only: certified products have their own.
pub const VID: u16 = 0xFFF1;
pub const PID: u16 = 0x8001;

/// The basic commissioning window: 15 minutes.
pub const WINDOW_S: u16 = 900;

/// Where the bridge keeps its settings (NVS on the S3).
pub trait Store: Send + Sync {
    fn get(&self, key: &str) -> Option<String>;
    fn set(&self, key: &str, value: Option<&str>) -> Result<(), String>;
    /// Erases the stack's state (fabrics, ACLs, …) while the stack is not
    /// running: `matter/reset` with the bridge off or failed.
    fn erase_stack(&self) -> Result<(), String>;
}

/// Store keys.
pub mod key {
    /// The setup code (`<passcode> <discriminator>`).
    pub const CODE: &str = "code";
    /// The endpoint map (`crate::epmap`).
    pub const EPMAP: &str = "epmap";
    /// `0`: the bridge is off.
    pub const ENABLED: &str = "enabled";
}

/// The service, shared by the app thread (requests) and the Matter thread.
#[derive(Clone)]
pub struct Service {
    pub link: Arc<Link>,
    store: Arc<dyn Store>,
    code: SetupCode,
    enabled: bool,
}

impl Service {
    /// Loads the settings, makes the setup code the first time (`rand`:
    /// random `u32`s) and registers `matter/*` with `app`.
    pub fn new(app: &App, store: Arc<dyn Store>, rand: impl FnMut() -> u32) -> Self {
        let code = match store.get(key::CODE).as_deref().and_then(SetupCode::parse) {
            Some(c) => c,
            None => {
                let c = SetupCode::generate(rand);
                if let Err(e) = store.set(key::CODE, Some(&c.to_text())) {
                    warn!("matter: setup code not stored: {e}");
                }
                c
            }
        };
        let enabled = store.get(key::ENABLED).as_deref() != Some("0");
        let s = Self {
            link: Arc::new(Link::default()),
            store,
            code,
            enabled,
        };
        s.link.status.lock().unwrap().state = if enabled { "starting" } else { "disabled" };
        app.add_hook(Box::new(MatterHook {
            svc: s.clone(),
            last: None,
        }));
        s
    }

    /// Whether the bridge runs (`matter/config/set`; applied at the next start).
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn code(&self) -> SetupCode {
        self.code
    }

    /// The hub's side of the bridge for the Matter thread.
    pub fn hub_side(&self, app: App) -> AppSide {
        AppSide {
            app,
            sid: None,
            link: self.link.clone(),
            store: self.store.clone(),
            stack_free: None,
        }
    }

    /// Logs the onboarding data (the console's view of it).
    pub fn log_pairing(&self) {
        info!(
            "matter: manual pairing code {}, QR {} (discriminator {}, VID 0x{VID:04X} PID 0x{PID:04X}, test attestation)",
            self.code.manual_code(),
            self.code.qr_text(VID, PID),
            self.code.discriminator
        );
    }

    /// Asks the Matter thread for the basic commissioning window.
    pub fn open_window(&self) {
        self.link.open_window.store(true, Ordering::SeqCst);
        self.link.kick();
    }

    /// The console's `matter`: state and onboarding data.
    pub fn console_text(&self) -> String {
        let st = self.link.status.lock().unwrap().clone();
        format!(
            "matter: {} ({} controllers, {} devices on {} endpoints){}\r\n\
             manual pairing code {}\r\nQR {}\r\n",
            if self.enabled { st.state } else { "disabled" },
            st.fabrics,
            st.devices,
            st.endpoints,
            st.last_error
                .map(|e| format!(", last error: {e}"))
                .unwrap_or_default(),
            self.code.manual_code(),
            self.code.qr_text(VID, PID),
        )
    }

    fn status_json(&self) -> J {
        let st = self.link.status.lock().unwrap().clone();
        json!({
            "enabled": self.enabled,
            "state": st.state,
            "fabrics": st.fabrics,
            "devices": st.devices,
            "endpoints": st.endpoints,
            "commands": st.commands,
            "command_errors": st.command_errors,
            "reports": st.reports,
            "api_resyncs": st.api_resyncs,
            "last_error": st.last_error,
            "stack_min_free": st.stack_min_free,
            "vendor_id": VID,
            "product_id": PID,
            "test_attestation": true,
            "manual_code": self.code.manual_code(),
            "qr_code": self.code.qr_text(VID, PID),
            "discriminator": self.code.discriminator,
        })
    }
}

/// `matter/*` on the app thread.
struct MatterHook {
    svc: Service,
    last: Option<(&'static str, usize)>,
}

impl RequestHook for MatterHook {
    fn prefix(&self) -> &'static str {
        "matter/"
    }

    fn feature(&self) -> Option<&'static str> {
        Some("matter")
    }

    fn request(&mut self, ty: &str, req: &J) -> Result<J, ApiError> {
        let s = &self.svc;
        match ty {
            "matter/status" => Ok(s.status_json()),
            "matter/pairing" => {
                let qr = s.code.qr_text(VID, PID);
                Ok(json!({
                    "manual_code": s.code.manual_code(),
                    "qr_code": qr,
                    "qr_svg": qr_svg(&qr),
                    "discriminator": s.code.discriminator,
                    "passcode": s.code.passcode,
                }))
            }
            "matter/commissioning/open" => {
                if !s.enabled {
                    return Err(ApiError::new("unavailable", "the Matter bridge is off"));
                }
                s.open_window();
                Ok(json!({"window_s": WINDOW_S, "manual_code": s.code.manual_code()}))
            }
            "matter/reset" => {
                if req["confirm"] != J::Bool(true) {
                    return Err(ApiError::new(
                        "invalid_value",
                        "confirm: true resets the Matter side (its fabrics, its endpoints): every controller loses the hub",
                    ));
                }
                let running = s.enabled && s.link.status.lock().unwrap().state != "failed";
                if running {
                    s.link.reset.store(true, Ordering::SeqCst);
                    s.link.kick();
                } else {
                    // No Matter thread to ask: the stored state is erased
                    // here, and the next start begins uncommissioned with
                    // new endpoint IDs.
                    s.store
                        .erase_stack()
                        .and_then(|()| s.store.set(key::EPMAP, None))
                        .map_err(|e| ApiError::new("internal_error", e))?;
                    warn!(
                        "matter: the Matter side's stored state erased (the bridge is not running)"
                    );
                }
                Ok(json!({"reset": true}))
            }
            "matter/config/set" => {
                let Some(on) = req["enabled"].as_bool() else {
                    return Err(ApiError::new("invalid_value", "enabled: true or false"));
                };
                s.store
                    .set(key::ENABLED, Some(if on { "1" } else { "0" }))
                    .map_err(|e| ApiError::new("internal_error", e))?;
                Ok(json!({"enabled": on, "restart_required": on != s.enabled}))
            }
            other => Err(ApiError::new(
                "not_found",
                format!("unknown request {other}"),
            )),
        }
    }

    fn event(&mut self) -> Option<J> {
        let (state, fabrics) = {
            let st = self.svc.link.status.lock().unwrap();
            (st.state, st.fabrics)
        };
        if self.last == Some((state, fabrics)) {
            return None;
        }
        self.last = Some((state, fabrics));
        Some(json!({"topic": "matter_status", "state": state, "fabrics": fabrics}))
    }
}

/// The API session's sink: frames go to the Matter thread.
struct Sink {
    link: Arc<Link>,
    epoch: u32,
}

impl SessionSink for Sink {
    fn send(&mut self, text: &str) -> bool {
        self.link.push(self.epoch, text.to_string())
    }

    fn send_owned(&mut self, text: String) -> bool {
        self.link.push(self.epoch, text)
    }

    fn alive(&self) -> bool {
        !self.link.lost()
    }
}

/// [`HubSide`] on the hub's [`App`].
pub struct AppSide {
    app: App,
    sid: Option<hub_devices::api::SessionId>,
    link: Arc<Link>,
    store: Arc<dyn Store>,
    /// The Matter thread's least free stack (the platform's high-water mark).
    pub stack_free: Option<fn() -> usize>,
}

impl HubSide for AppSide {
    fn open(&mut self, epoch: u32) {
        if let Some(sid) = self.sid.take() {
            self.app.disconnect(sid);
        }
        self.sid = self.app.connect_trusted(Box::new(Sink {
            link: self.link.clone(),
            epoch,
        }));
    }

    fn send(&mut self, text: String) -> bool {
        self.sid.is_some_and(|sid| self.app.text(sid, text))
    }

    fn load_map(&mut self) -> Option<String> {
        self.store.get(key::EPMAP)
    }

    fn save_map(&mut self, text: &str) {
        if let Err(e) = self.store.set(key::EPMAP, Some(text)) {
            warn!("matter: endpoint map not stored: {e}");
        }
    }

    fn stack_free(&self) -> Option<usize> {
        self.stack_free.map(|f| f())
    }
}

/// Runs the stack over a network the hub manages, until it fails:
/// startup (the commissioning window opens while no controller has the
/// hub), the node with the bridge's data model, and the requests of
/// [`Link`]: the commissioning window again, the Matter side's reset.
#[allow(clippy::too_many_arguments)]
pub async fn run<const B: usize, U, N, M, C, S, H>(
    stack: &mut Stack<'_, B>,
    link: Arc<Link>,
    hub: H,
    net: U,
    netif: N,
    mdns: M,
    crypto: C,
    mut store: S,
) -> Result<(), Error>
where
    U: NetStack,
    N: NetifDiag + NetChangeNotif,
    M: Mdns,
    C: Crypto,
    S: KvBlobStore,
    H: HubSide,
{
    let seed = {
        let mut r = crypto.weak_rand()?;
        rand_core::Rng::next_u32(&mut r)
    };
    let dm = Dm::new(link.clone(), hub, seed);
    // The hub's network: up before the stack and after it (no Ethernet
    // diagnostics: it is Wi-Fi to the controllers, see the netif).
    let mut eth = PreexistingEthernet::new(net, netif, (), mdns);
    loop {
        stack.startup(&crypto, &mut store).await?;
        let reset = {
            let kv = stack.kv(&mut store);
            let model = dm.data_model(stack.matter(), crypto.weak_rand()?);
            let mut node = core::pin::pin!(stack.run_eth(&mut eth, &crypto, &model, &kv, ()));
            loop {
                match select(&mut node, link.kicked()).await {
                    Either::First(r) => {
                        link.status.lock().unwrap().state = "failed";
                        return r;
                    }
                    Either::Second(()) => {
                        if link.open_window.swap(false, Ordering::SeqCst) {
                            match stack
                                .matter()
                                .open_basic_comm_window(WINDOW_S, &crypto, &())
                            {
                                Ok(()) => {
                                    info!("matter: commissioning window open for {WINDOW_S} s")
                                }
                                Err(e) if e.code() == ErrorCode::Busy => {
                                    info!("matter: the commissioning window is open already")
                                }
                                Err(e) => warn!("matter: commissioning window: {e:?}"),
                            }
                        }
                        if link.reset.swap(false, Ordering::SeqCst) {
                            break true;
                        }
                    }
                }
            }
        };
        if reset {
            warn!("matter: resetting the Matter side (fabrics, endpoints)");
            // The stack opens the window again when it starts uncommissioned:
            // an open one would fail it with Busy.
            stack.matter().close_comm_window(&())?;
            stack
                .reset(
                    &crypto,
                    dm.data_model(stack.matter(), crypto.weak_rand()?),
                    &mut store,
                )
                .await?;
            dm.reset();
        }
    }
}
