//! The [`Hub`]'s install codes (`docs/install-codes.md`): the link keys
//! derived from devices' install codes go to the NCP's trust center with
//! `SEC_SET_INSTALL_KEY` ([`crate::install_key`]). The NCP keeps them in
//! RAM, so the hub keeps them too ([`PendingCodes`]): it lists them,
//! replays them with their remaining time after every NCP restart (the
//! resume, as the host endpoints), and drops one once its device has
//! announced itself (its Device_annce), telling the NCP (`ttl_s` 0). An
//! expired code goes from the hub's table; the NCP drops it at the same
//! time by its own `ttl_s`. A network leave, formation or restore drops
//! them all, on both sides. Codes and keys are never logged.

use std::time::Duration;

use hub_coord::install_code::{MAX_PENDING, PendingCode, PendingCodes, PendingEntry};
use log::{debug, info, warn};
use zigbee_zrhp::msg::data::EvtApsDataIndication;
use zigbee_zrhp::msg::ids;
use zigbee_zrhp::msg::network::EvtDeviceJoined;
use zigbee_zrhp::types::{Ieee, Status};

use super::Hub;
use crate::driver::{self, CallOpts, Error, Message, Negotiated};
use crate::install_key::{
    INSTALL_KEY_TABLE, INSTALL_KEYS, MAX_TTL_S, SEC_SET_INSTALL_KEY, SecSetInstallKey,
};

/// ZDO Device_annce.
const ZDO_DEVICE_ANNCE: u16 = 0x0013;

/// The hub's side of the NCP's install-key table.
#[derive(Debug, Default)]
pub(super) struct InstallCodes {
    codes: PendingCodes,
    /// The NCP's trust center admits devices with an install code only:
    /// the last `NWK_PERMIT_JOIN` it accepted had flags bit 1. Replayed
    /// with the open window's remainder after an NCP restart.
    window_only: bool,
}

/// The IEEE address a Device_annce (an `EVT_APS_DATA_INDICATION` of ZDO
/// cluster 0x0013: TSN, NWK, IEEE, capability) announces.
fn annce_ieee(m: &Message) -> Option<u64> {
    if m.msg_id != ids::EVT_APS_DATA_INDICATION {
        return None;
    }
    let e: EvtApsDataIndication = m.decode().ok()?;
    if e.profile != 0 || e.cluster != ZDO_DEVICE_ANNCE {
        return None;
    }
    Some(u64::from_le_bytes(e.asdu.0.get(3..11)?.try_into().ok()?))
}

/// Seconds left of `e` at `now` (ms) as an NCP `ttl_s`: at least 1.
fn ttl_left(e: &PendingEntry, now: u64) -> u32 {
    e.expires_at
        .saturating_sub(now)
        .div_ceil(1000)
        .clamp(1, u64::from(MAX_TTL_S)) as u32
}

impl Hub {
    /// The NCP's install-key table, `ttl_s` 0 removing `ieee`'s entry.
    fn set_install_key(
        &self,
        ieee: u64,
        key: [u8; 16],
        ttl_s: u32,
        opts: CallOpts,
    ) -> Result<(), Error> {
        let body = SecSetInstallKey {
            ieee: Ieee::from_u64(ieee),
            key,
            ttl_s,
        };
        self.inner.client.call(&body, opts).map(|_| ())
    }

    /// Drops the codes that expired (the NCP drops them by itself).
    fn expire_codes(&self, ic: &mut InstallCodes) {
        for e in ic.codes.expire(self.now_ms()) {
            info!("hub: the install code of {:016X} expired", e.ieee);
        }
    }

    /// How many install codes the NCP takes at once: its table
    /// (`INSTALL_KEY_TABLE`), at most [`MAX_PENDING`]; 0 without
    /// `INSTALL_KEYS`.
    pub fn install_code_capacity(&self) -> usize {
        match self.inner.client.session() {
            Some(s) if s.negotiated.has(INSTALL_KEYS) => s
                .negotiated
                .capacity(INSTALL_KEY_TABLE)
                .map_or(MAX_PENDING, |n| (n as usize).min(MAX_PENDING)),
            _ => 0,
        }
    }

    /// The NCP's trust center takes `key` for `ieee`'s join for `ttl`
    /// (1 s to 24 h; a key of `ieee` it held is replaced). Errors:
    /// `UNSUPPORTED_COMMAND` (no `INSTALL_KEYS`, nothing sent), `NO_SPACE`
    /// (the hub's table full, nothing sent; or the NCP's), the NCP's
    /// refusal.
    pub fn install_code_add(&self, ieee: u64, key: [u8; 16], ttl: Duration) -> Result<(), Error> {
        if !self.ncp_has(INSTALL_KEYS) {
            return Err(Error::Status(Status::UnsupportedCommand));
        }
        let ttl_s = ttl.as_secs().clamp(1, u64::from(MAX_TTL_S)) as u32;
        let limit = self.install_code_capacity();
        {
            let mut ic = self.inner.icodes.lock().unwrap();
            self.expire_codes(&mut ic);
            if !ic.codes.contains(ieee) && ic.codes.entries().len() >= limit {
                return Err(Error::Status(Status::NoSpace));
            }
        }
        // From before the request: the hub's copy never outlives the NCP's.
        let expires_at = self.now_ms() + u64::from(ttl_s) * 1000;
        self.set_install_key(ieee, key, ttl_s, CallOpts::default())?;
        let mut ic = self.inner.icodes.lock().unwrap();
        if !ic.codes.add(ieee, key, expires_at) {
            drop(ic);
            // Another code took the last place meanwhile.
            let _ = self.set_install_key(ieee, key, 0, CallOpts::default());
            return Err(Error::Status(Status::NoSpace));
        }
        info!("hub: install code of {ieee:016X} added ({ttl_s} s)");
        Ok(())
    }

    /// Removes `ieee`'s code from the NCP and then the hub; `false` when the
    /// hub held none. A device that joined with it keeps its link key (the
    /// NCP's removal never touches a joined device).
    ///
    /// An NCP with `INSTALL_KEYS` is always told (`ttl_s` 0; removing an
    /// absent entry is `SUCCESS`), whether or not the hub holds a copy: an
    /// entry of an earlier hub run (the NCP not restarted since) or of a
    /// removal whose answer was lost goes as well. The hub's copy goes only
    /// once the NCP confirmed; on an error it stays, so the replay after an
    /// NCP restart and a retried removal still know the code.
    pub fn install_code_remove(&self, ieee: u64) -> Result<bool, Error> {
        if self.inner.client.session().is_some() && !self.ncp_has(INSTALL_KEYS) {
            // No entries on this NCP: the replay dropped the hub's copies.
            return Ok(self.inner.icodes.lock().unwrap().codes.remove(ieee).is_some());
        }
        // The NCP removes by the IEEE (`ttl_s` 0 ignores the key). No
        // session: the call fails and the copy stays.
        self.set_install_key(ieee, [0; 16], 0, CallOpts::default())?;
        let removed = self.inner.icodes.lock().unwrap().codes.remove(ieee).is_some();
        if removed {
            info!("hub: install code of {ieee:016X} removed");
        } else {
            info!("hub: install code of {ieee:016X} removed from the NCP (the hub held none)");
        }
        Ok(removed)
    }

    /// The codes waiting for their devices (no keys).
    pub fn install_codes(&self) -> Vec<PendingCode> {
        let mut ic = self.inner.icodes.lock().unwrap();
        self.expire_codes(&mut ic);
        ic.codes.list(self.now_ms())
    }

    /// The network is left or replaced: the NCP drops every install key.
    pub(super) fn install_codes_clear(&self) {
        let mut ic = self.inner.icodes.lock().unwrap();
        if !ic.codes.is_empty() {
            info!(
                "hub: {} install codes dropped with the network",
                ic.codes.entries().len()
            );
        }
        *ic = InstallCodes::default();
    }

    /// The NCP accepted a `NWK_PERMIT_JOIN` with (`only`) or without flags
    /// bit 1.
    pub(super) fn set_window_only(&self, only: bool) {
        self.inner.icodes.lock().unwrap().window_only = only;
    }

    /// Whether the window the resume replays is open to install codes only.
    pub(super) fn window_only(&self) -> bool {
        self.inner.icodes.lock().unwrap().window_only
    }

    /// Once a second: expired codes go.
    pub(super) fn install_codes_tick(&self) {
        let mut ic = self.inner.icodes.lock().unwrap();
        if !ic.codes.is_empty() {
            self.expire_codes(&mut ic);
        }
    }

    /// The resume (an NCP restart dropped the NCP's table): the waiting
    /// codes again, each for its remaining time. Without `INSTALL_KEYS` now
    /// (another NCP image) they are dropped; a code the NCP refuses goes.
    pub(super) fn replay_install_codes(&self, negotiated: &Negotiated) -> Result<(), Error> {
        let entries: Vec<PendingEntry> = {
            let mut ic = self.inner.icodes.lock().unwrap();
            self.expire_codes(&mut ic);
            ic.codes.entries().to_vec()
        };
        if entries.is_empty() {
            return Ok(());
        }
        if !negotiated.has(INSTALL_KEYS) {
            warn!(
                "hub: this NCP takes no install codes (capability bit 27): {} waiting dropped",
                entries.len()
            );
            self.inner.icodes.lock().unwrap().codes.clear();
            return Ok(());
        }
        let mut replayed = 0;
        for e in &entries {
            let ttl_s = ttl_left(e, self.now_ms());
            match self.set_install_key(e.ieee, e.key, ttl_s, self.opts(Duration::from_secs(5))) {
                Ok(()) => replayed += 1,
                Err(err @ (Error::LinkReset | Error::Closed)) => return Err(err),
                Err(Error::Status(s)) => {
                    warn!(
                        "hub: the install code of {:016X} not replayed ({s:?}): dropped",
                        e.ieee
                    );
                    self.inner.icodes.lock().unwrap().codes.remove(e.ieee);
                }
                Err(err) => warn!(
                    "hub: the install code of {:016X} not replayed: {err}",
                    e.ieee
                ),
            }
        }
        info!("hub: {replayed} install codes replayed");
        Ok(())
    }

    /// The NCP's events: a join the trust center admitted (not a secured
    /// rejoin) marks its device's code `admitted`; the device's
    /// Device_annce uses it up, and the NCP's entry goes (`ttl_s` 0, its
    /// answer not awaited: the lifecycle thread does not wait here, and
    /// the NCP drops the entry at its expiry anyway).
    pub(super) fn install_codes_event(&self, m: &Message) {
        let mut ic = self.inner.icodes.lock().unwrap();
        if ic.codes.is_empty() {
            return;
        }
        if m.msg_id == ids::EVT_DEVICE_JOINED {
            if let Ok(e) = m.decode::<EvtDeviceJoined>()
                && e.decision == 0
                && e.join_type != 1
                && ic.codes.admitted(e.ieee.to_u64())
            {
                info!(
                    "hub: {:016X} admitted with its install code",
                    e.ieee.to_u64()
                );
            }
            return;
        }
        let Some(e) = annce_ieee(m).and_then(|ieee| ic.codes.used(ieee)) else {
            return;
        };
        drop(ic);
        info!("hub: {:016X} joined with its install code", e.ieee);
        let body = SecSetInstallKey {
            ieee: Ieee::from_u64(e.ieee),
            key: e.key,
            ttl_s: 0,
        };
        let sent = driver::encode_body(&body).and_then(|p| {
            self.inner
                .client
                .start(SEC_SET_INSTALL_KEY, p, CallOpts::default())
        });
        if let Err(err) = sent {
            debug!(
                "hub: the NCP's install key of {:016X} not removed: {err}",
                e.ieee
            );
        }
    }
}
