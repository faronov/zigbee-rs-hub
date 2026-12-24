//! The engine's Green Power hooks in an image without a sink (no feature
//! `green-power`).

use serde_json::{Map, Value as J};

use super::types::{GpEvent, GpdId};
use crate::device::Millis;
use crate::hub::control::GpRemoved;
use crate::hub::{ApiError, Hub};
use crate::transport::ZigbeeTransport;
use crate::zcl::frame::ReadRecord;

/// The generic GP tier's names the shared code uses.
pub mod generic {
    use crate::device::AttrCache;
    use crate::fingerprint::Fingerprint;
    use crate::model::EntityDef;

    /// Pseudo cluster of the commands seen.
    pub const SEEN_COMMANDS: u16 = 0xFFFF;

    /// Not tracked for availability: nothing of it is heard.
    pub fn is_switch(_device_id: u8) -> bool {
        true
    }

    /// None.
    pub fn gp_generic_entities(_fp: &Fingerprint, _attrs: &AttrCache) -> Vec<EntityDef> {
        Vec::new()
    }
}

/// No bindings.
pub mod bindings {
    /// Never made.
    pub enum GpBindingRecord {}
}

/// What the application stores and restores.
pub mod stored {
    pub use super::super::{GP_BIND_KEY, GP_MARK_KEY};
    use super::bindings::GpBindingRecord;
    use serde_json::Value as J;

    /// A backup's bindings are left out: nothing here could run them.
    pub fn check_bindings(_piece: &J, _list: &mut Vec<GpBindingRecord>) -> Result<(), String> {
        Ok(())
    }
}

impl<T: ZigbeeTransport> Hub<T> {
    /// No backend of this image has a sink.
    pub fn on_gp_event(&mut self, _ev: GpEvent, _now: Millis) {}
    /// Nothing to store.
    pub fn gp_export(&self) -> impl Iterator<Item = (String, Vec<u8>)> + '_ {
        std::iter::empty()
    }
    /// Stored bindings are not read.
    pub fn gp_reserve(&mut self, _key: &str, _mark: &[u8]) {}
    /// Stored bindings are not read.
    pub fn gp_import(&mut self, _bytes: &[u8]) -> Result<(), String> {
        Ok(())
    }
    /// There are none.
    pub fn gp_replace_bindings(&mut self, _list: Vec<bindings::GpBindingRecord>) {}
    /// Nothing waits.
    pub fn gp_resume(&mut self, _now: Millis) {}
    pub(crate) fn gp_probe_result(&mut self, _nwk: u16, _recs: &[ReadRecord], _now: Millis) {}
    pub(crate) fn gp_tick(&mut self, _now: Millis) {}
    pub(crate) fn gp_window_tick(&mut self, _now: Millis) {}
    pub(crate) fn gp_target_announced(&mut self, _device: &str, _now: Millis) {}
    pub(crate) fn gp_target_forgotten(&mut self, _device: &str) {}
    pub(crate) fn gp_binding_ids(&self, _: Option<&str>, _: Option<&str>) -> Vec<u32> {
        Vec::new()
    }
    pub(crate) fn gp_binding_item(&self, _id: u32) -> Option<J> {
        None
    }
    pub(crate) fn gp_commissioning_status(&self, _now: Millis) -> J {
        J::Null
    }
    pub(crate) fn gp_binding_attrs(&self, _: &str, _: usize) -> Option<Map<String, J>> {
        None
    }

    /// A device of another radio's time: only the hub knows it.
    pub(crate) fn gp_remove(
        &mut self,
        _gpd: GpdId,
        _send_remove: bool,
        removed: GpRemoved,
        _now: Millis,
    ) -> Result<J, ApiError> {
        let GpRemoved::Device(id) = removed;
        self.forget_device(&id);
        Ok(J::Null)
    }
}
