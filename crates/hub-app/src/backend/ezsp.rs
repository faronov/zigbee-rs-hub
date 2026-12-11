//! EZSP (`hub-ezsp`): an EmberZNet NCP keeps the network in its own NVM
//! (`NcpNv`); the hub's records are [`NcpNvRecords`] in the hub's own
//! store, and the app decides whose they are (`docs/ezsp-backend.md`).

use std::sync::Arc;

use hub_coord::BackendKind;
use hub_ezsp::coord::{EzspCoordinator, EzspOptions, StoredNetwork};
use hub_ezsp::host::{Clock, Transport};
use hub_store::Store;

use super::{Backend, NcpNvRecords, Stored};

impl Backend {
    /// The EZSP backend on `transport` (the NCP's UART) and `clock`, with
    /// the hub's records in `store`. The TX power the operator set in an
    /// earlier run (`ezsp/tx_power`) is applied unless `opts` sets one.
    ///
    /// Every session brings up the network stored on the NCP only when
    /// these records own it ([`NcpNvRecords::may_bring_up`], asked before
    /// `networkInit` through `EzspOptions::network_gate`): an NCP may come
    /// from another host (a USB stick moved from another coordinator, a
    /// radio that ran other firmware), and its network stays down,
    /// untouched, until the operator's `network/adopt` (it becomes the
    /// hub's), `network/reset` (a new network) or `network/restore`.
    ///
    /// # Panics
    ///
    /// When the app starts it, for an invalid host configuration in `opts`.
    pub fn ezsp<T, C>(transport: T, clock: C, mut opts: EzspOptions, store: Store) -> Backend
    where
        T: Transport + 'static,
        C: Clock + 'static,
    {
        let records = Arc::new(NcpNvRecords::open(BackendKind::Ezsp, store));
        opts.network_gate = Some(records.clone());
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
/// ([`Backend::ezsp`]).
impl hub_ezsp::coord::NetworkGate for NcpNvRecords {
    fn may_init(&self, ncp_eui64: [u8; 8], stored: &StoredNetwork) -> Result<(), &'static str> {
        self.may_bring_up(ncp_eui64, &stored_of(stored))
    }

    fn held(&self, stored: &StoredNetwork) {
        self.held_stored(&stored_of(stored));
    }

    fn adopted(&self, network: &hub_coord::NetworkIdentity) -> Result<(), String> {
        self.adopted_network(network).map_err(|e| e.to_string())
    }
}

fn stored_of(s: &StoredNetwork) -> Stored {
    match s {
        StoredNetwork::None => Stored::None,
        StoredNetwork::Network(n) => Stored::Network {
            pan_id: n.pan_id,
            ext_pan_id: n.ext_pan_id,
            channel: n.channel,
            children: n.children,
        },
        StoredNetwork::Unreadable => Stored::Unknown,
    }
}
