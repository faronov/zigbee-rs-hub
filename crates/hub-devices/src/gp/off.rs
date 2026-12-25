//! The engine's Green Power hooks in an image without a sink (no feature
//! `green-power`).

use serde_json::{Map, Value as J};

use super::types::{GpEvent, GpdId};
use crate::device::Millis;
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

/// Bindings of a backup file, kept for an image that runs them.
pub mod bindings {
    /// A record as it came.
    pub struct GpBindingRecord {
        /// Its ID.
        pub id: u32,
        /// JSON text for the store.
        pub text: String,
    }
}

/// What the application stores and restores.
pub mod stored {
    pub use super::super::{GP_BIND_KEY, GP_CONFIG_KEY, GP_MARK_KEY, MAX_BINDINGS};
    use super::bindings::GpBindingRecord;
    use serde_json::Value as J;

    /// Bindings of a backup file, added to `list` as they arrive in pieces.
    /// The image that runs them checks the rest, and takes them as a
    /// backup's (`restored`).
    pub fn check_bindings(piece: &J, list: &mut Vec<GpBindingRecord>) -> Result<(), String> {
        for v in piece.as_array().ok_or("gp_bindings is not a list")? {
            let at = list.len();
            let id = v["id"].as_u64().and_then(|i| u32::try_from(i).ok());
            let id = id.filter(|i| *i > 0 && list.iter().all(|b| b.id != *i));
            let Some(id) = id.filter(|_| at < MAX_BINDINGS) else {
                return Err(format!("gp_bindings[{at}]: its ID, or too many"));
            };
            let mut v = v.clone();
            v["restored"] = true.into();
            let text = v.to_string();
            list.push(GpBindingRecord { id, text });
        }
        Ok(())
    }
}

impl<T: ZigbeeTransport> Hub<T> {
    /// No backend of this image has a sink.
    pub fn on_gp_heard(&mut self, _: GpEvent, _: hub_coord::Heard, _now: Millis) -> bool {
        true
    }
    /// Nothing to store.
    pub fn gp_export(&self) -> impl Iterator<Item = (String, Vec<u8>)> + '_ {
        std::iter::empty()
    }
    /// Stored bindings are not read.
    pub fn gp_reserve(&mut self, _key: &str, _mark: &[u8]) {}
    /// Stored bindings are not read.
    pub fn gp_import(&mut self, _key: &str, _bytes: &[u8]) -> Result<(), String> {
        Ok(())
    }
    /// There are none.
    pub fn gp_forget(&mut self) {}
    /// Nothing waits.
    pub fn gp_waits(&self) -> bool {
        false
    }
    pub(crate) fn gp_proxy_seen(&mut self, _device: &str) {}
    /// Nothing waits.
    pub fn gp_resume(&mut self, _now: Millis) {}
    pub(crate) fn gp_group_changed(&mut self) {}
    pub(crate) fn gp_probe_result(&mut self, _nwk: u16, _recs: &[ReadRecord], _now: Millis) {}
    pub(crate) fn gp_tick(&mut self, _now: Millis) {}
    pub(crate) fn gp_gone(&mut self, _gpd: GpdId) {}
    /// No sink.
    pub fn gp_session(&mut self) {}
    /// There are none.
    pub fn gp_drop_bindings(&mut self, _ids: &[u32]) {}
    /// There is no window.
    pub fn gp_window_open(&self) -> bool {
        false
    }
    /// There is no window.
    pub fn gp_commissioning_close(&mut self, _now: Millis) -> Result<(), ApiError> {
        Ok(())
    }
    /// No settings.
    pub fn gp_apply_config(&mut self, _now: Millis) {}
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
        id: String,
        _now: Millis,
    ) -> Result<J, ApiError> {
        self.forget_device(&id);
        Ok(J::Null)
    }
}
