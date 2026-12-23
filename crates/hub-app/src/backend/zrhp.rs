//! ZRHP (`hub-ncp`): the host core's store holds the hub's records and the
//! backend decides their ownership (`HostStore`: migration, upkeep, the
//! gate; design §2.7, PR I).

use std::io;
use std::sync::Arc;

use hub_coord::{CoordStatus, NetworkAdmin, RegistryState};
use hub_ncp::Hub;
use hub_ncp::coord::{ZrhpAdmin, ZrhpCoordinator, ZrhpRadio};
use hub_devices::json;
use serde_json::Value as J;

use super::{Backend, Records, Report};

impl Records for Hub {
    fn registry(&self) -> RegistryState {
        Hub::registry(self)
    }

    fn hidden_devices(&self) -> Vec<String> {
        let closed = hub_ncp::coord::owner::gate(Hub::registry(self)) == hub_store::Gate::Closed;
        if closed { self.with_store(|s| s.kv_keys(crate::registry::DEV)) } else { Vec::new() }
    }

    fn adopt(&self, _: Report<'_>) -> io::Result<RegistryState> {
        self.registry_adopt()
    }

    fn clear(&self, _: Report<'_>) -> io::Result<usize> {
        self.registry_clear()
    }

    /// Not while the NCP is another's (`Ownership::Mismatch`: a remote radio
    /// or a swapped NCP with its own network): no device traffic, no import
    /// of its devices, the records read-only (`Hub::registry`).
    fn verified(&self) -> bool {
        !self.ncp_mismatch()
    }

    fn adopt_refused(&self) -> Option<&'static str> {
        self.ncp_mismatch().then_some(hub_ncp::lifecycle::MISMATCH_HINT)
    }

    fn system(&self, _: &CoordStatus) -> (J, J) {
        let st = self.status();
        let store = super::store_facts(st.store_volatile, &st.journal);
        let ncp = json!({
            "fw": st.ncp.as_ref().map(|s| s.negotiated.fw.clone()),
            "resumes": st.resumes,
            "restarts": st.ncp_restarts,
            "last_error": st.last_error,
            "slots": st.slots.iter().map(|s| json!({"slot": s.slot, "state": s.state, "version": format!("0x{:08X}", s.version)})).collect::<Vec<_>>(),
        });
        (store, ncp)
    }
}

impl Backend {
    /// The ZRHP backend on a running host core: the pump's coordinator
    /// (on the core's `hub-lifecycle` thread), [`ZrhpAdmin`], the host store's records and PTA
    /// coexistence.
    pub fn zrhp(hub: Hub) -> Backend {
        let h = hub.clone();
        Backend {
            coordinator: Box::new(move |cfg, events| {
                let admin: Arc<dyn NetworkAdmin> = Arc::new(ZrhpAdmin::new(h.clone()));
                (Box::new(ZrhpCoordinator::start(h, cfg, events)), admin)
            }),
            kv: Arc::new(hub.clone()),
            radio: Some(Arc::new(ZrhpRadio(hub))),
            kind: hub_coord::BackendKind::Zrhp,
            #[cfg(feature = "remote-radio")]
            remote: None,
        }
    }
}
