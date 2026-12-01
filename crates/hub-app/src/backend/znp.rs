//! ZNP (`hub-znp`): a TI Z-Stack 3.x.0 coordinator keeps the network in
//! its own NV (`NcpNv`); the hub's records are [`NcpNvRecords`] in the
//! hub's own store, and the app decides whose they are, as for EZSP
//! (`docs/znp-backend.md`).

use std::sync::Arc;

use hub_coord::BackendKind;
use hub_store::Store;
use hub_znp::coord::{ZnpCoordinator, ZnpOptions};
use hub_znp::host::{Clock, Transport};

use super::{Backend, NcpNvRecords};

impl Backend {
    /// The ZNP backend on `transport` (the radio's UART) and `clock`, with
    /// the hub's records in `store`. The TX power the operator set in an
    /// earlier run (`znp/tx_power`) is applied unless `opts` sets one; the
    /// NCP health watchdog keeps its backoff in the records
    /// (`znp/watchdog`) unless `opts` names another store.
    ///
    /// # Panics
    ///
    /// When the app starts it, if the worker thread cannot be spawned.
    pub fn znp<T, C>(transport: T, clock: C, mut opts: ZnpOptions, store: Store) -> Backend
    where
        T: Transport + 'static,
        C: Clock + 'static,
    {
        let records = Arc::new(NcpNvRecords::open(BackendKind::Znp, store));
        if opts.tx_power.is_none() {
            opts.tx_power = records.tx_power();
        }
        // Nothing queued goes out to a network the records have not
        // vouched for (the worker closes it when a session ends or starts).
        opts.traffic = Some(records.traffic());
        opts.traffic_hold = records.traffic_hold();
        // The NCP health watchdog's backoff survives hub restarts
        // (`znp/watchdog`).
        if opts.watchdog_store.is_none() {
            opts.watchdog_store = Some(records.clone());
        }
        Backend {
            coordinator: Box::new(move |cfg, events| {
                let (coord, admin) = ZnpCoordinator::start(transport, clock, opts, cfg, events).expect("ZNP worker thread");
                (Box::new(coord), Arc::new(admin))
            }),
            kv: records,
            radio: None,
            kind: BackendKind::Znp,
            #[cfg(feature = "remote-radio")]
            remote: None,
        }
    }
}
