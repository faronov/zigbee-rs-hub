//! EZSP (`hub-ezsp`): an EmberZNet NCP keeps the network in its own NVM
//! (`NcpNv`); the hub's records are [`NcpNvRecords`] in the hub's own
//! store, and the app decides whose they are (`docs/ezsp-backend.md`).

use std::sync::Arc;

use hub_coord::BackendKind;
use hub_ezsp::coord::{EzspCoordinator, EzspOptions};
use hub_ezsp::host::{Clock, Transport};
use hub_store::Store;

use super::{Backend, NcpNvRecords};

impl Backend {
    /// The EZSP backend on `transport` (the NCP's UART) and `clock`, with
    /// the hub's records in `store`. The TX power the operator set in an
    /// earlier run (`ezsp/tx_power`) is applied unless `opts` sets one.
    ///
    /// # Panics
    ///
    /// When the app starts it, for an invalid host configuration in `opts`.
    pub fn ezsp<T, C>(transport: T, clock: C, opts: EzspOptions, store: Store) -> Backend
    where
        T: Transport + 'static,
        C: Clock + 'static,
    {
        Self::ezsp_gated(transport, clock, opts, store, false)
    }

    /// [`Backend::ezsp`] for an NCP that may come from another host (a USB
    /// stick moved from another coordinator): a session brings up the
    /// network stored on the NCP only when the hub's records own it with
    /// that NCP as its coordinator ([`NcpNvRecords::may_bring_up`]);
    /// otherwise it stays down, untouched, until the operator's
    /// `network/reset` (a new network) or `network/restore` replaces it.
    ///
    /// # Panics
    ///
    /// As [`Backend::ezsp`].
    pub fn ezsp_owned_only<T, C>(transport: T, clock: C, opts: EzspOptions, store: Store) -> Backend
    where
        T: Transport + 'static,
        C: Clock + 'static,
    {
        Self::ezsp_gated(transport, clock, opts, store, true)
    }

    fn ezsp_gated<T, C>(transport: T, clock: C, mut opts: EzspOptions, store: Store, owned_only: bool) -> Backend
    where
        T: Transport + 'static,
        C: Clock + 'static,
    {
        let records = Arc::new(NcpNvRecords::open(BackendKind::Ezsp, store));
        if owned_only {
            opts.network_gate = Some(records.clone());
        }
        if opts.tx_power.is_none() {
            opts.tx_power = records.tx_power();
        }
        // Nothing queued goes out to a network the records have not
        // vouched for (the worker closes it when a session ends or starts).
        opts.traffic = Some(records.traffic());
        // Requests made while the records wait for a new session's network
        // wait with them (the app refuses new ones once they decided).
        opts.traffic_hold = records.traffic_hold();
        // The NCP health watchdog's backoff survives hub restarts.
        if opts.watchdog_store.is_none() {
            opts.watchdog_store = Some(records.clone());
        }
        Backend {
            coordinator: Box::new(move |cfg, events| {
                let (coord, admin) =
                    EzspCoordinator::start(transport, clock, opts, cfg, events).expect("EZSP host configuration");
                (Box::new(coord), Arc::new(admin))
            }),
            kv: records,
            radio: None,
            kind: BackendKind::Ezsp,
            #[cfg(feature = "remote-radio")]
            remote: None,
        }
    }
}

/// The records decide whether a session brings up the NCP's stored network
/// ([`Backend::ezsp_owned_only`]).
impl hub_ezsp::coord::NetworkGate for NcpNvRecords {
    fn may_init(&self, ncp_eui64: [u8; 8]) -> Result<(), String> {
        self.may_bring_up(ncp_eui64)
    }
}
