//! Devices that leave by themselves: removed at once when that is certain,
//! as with `devices/remove`; their record keeps what the user typed about
//! them ([`crate::registry::Registry::depart`]) for when they join again.

use hub_devices::hub::zigbee_id;

use super::*;

/// Devices that left whose settings are kept.
const DEPARTED_MAX: usize = 16;
/// The same on a hub without PSRAM (a smaller store).
const DEPARTED_MAX_NO_PSRAM: usize = 8;

impl Runner {
    /// A leave the coordinator reported: whether the device was removed for
    /// it. Only when the engine takes it for the device's own and for good
    /// ([`Engine::leaves_for_good`]), the network is up and nothing is
    /// changing it, and the store took what is kept of the device: else it
    /// stays, unavailable.
    #[inline(never)]
    pub(super) fn left_for_good(&mut self, ieee: u64, nwk: u16, rejoin: Option<bool>, now: Millis) -> bool {
        if !self.engine.leaves_for_good(ieee, nwk, rejoin) {
            return false;
        }
        let st = self.engine.transport.status();
        let steady = st.session == CoordSession::Ready && st.network_state == NetState::Up && !self.admin.network_changing();
        // Hubs without PSRAM are the ones with a limit of devices.
        let max = if self.cfg.max_devices.is_some() { DEPARTED_MAX_NO_PSRAM } else { DEPARTED_MAX };
        let epid = st.network.filter(|_| steady).map(|n| n.ext_pan_id);
        if !epid.is_some_and(|net| self.registry.depart(&*self.records, &self.engine, &zigbee_id(ieee), net, max)) {
            info!("app: {ieee:016x} left, but stays on the hub (network steady: {steady})");
            return false;
        }
        info!("app: device {ieee:016x} left the network by itself: removed");
        self.engine.leave_for_good(ieee, nwk, now);
        true
    }

    /// A device that had left was made again: its record is one of a device
    /// on the hub before anybody hears of it ([`crate::registry::Registry::back`]);
    /// refused by the store, it is tried again.
    pub(super) fn note_back(&mut self, now: Millis) {
        let made = self.engine.take_made();
        if made.is_empty() && (self.back.0.is_empty() || now < self.back.1) {
            return;
        }
        self.back.0.extend(made);
        self.back.0.retain(|ieee| {
            let id = zigbee_id(*ieee);
            self.engine.device(&id).is_some() && !self.registry.back(&*self.records, &mut self.engine, &id)
        });
        self.back.1 = now + crate::registry::FLUSH_MS;
    }

    /// What is stored of a removed device goes at the end of this input,
    /// not after a new life of it may have begun.
    pub(super) fn device_gone(&mut self, id: &str, now: Millis) {
        self.registry.touched(id, true, now);
        self.registry.touched("grp:", false, now);
        self.registry.hurry();
        self.last.forget(&*self.records, id);
        #[cfg(feature = "ota")]
        self.ota.forget(&*self.records, id);
    }
}
