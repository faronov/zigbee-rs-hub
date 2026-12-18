//! ZiGate (`hub-zigate`): a JN5169 running the Hub NCP ABI image keeps the
//! network in its own persistent memory (`NcpNv`); the hub's records are
//! [`NcpNvRecords`] in the hub's own store, and the app decides whose they
//! are, as for EZSP and ZNP (`docs/zigate-backend.md`).

use std::sync::Arc;

use hub_coord::BackendKind;
use hub_store::Store;
use hub_zigate::coord::{ZigateCoordinator, ZigateOptions};
use hub_zigate::host::{Clock, Transport};

use super::{Backend, NcpNvRecords};

impl Backend {
    /// The ZiGate backend on `transport` (the radio's UART) and `clock`,
    /// with the hub's records in `store`. The NCP health watchdog keeps
    /// its backoff in the records (`zigate/watchdog`) unless `opts` names
    /// another store.
    ///
    /// # Panics
    ///
    /// When the app starts it, if the worker thread cannot be spawned.
    pub fn zigate<T, C>(transport: T, clock: C, mut opts: ZigateOptions, store: Store) -> Backend
    where
        T: Transport + 'static,
        C: Clock + 'static,
    {
        let records = Arc::new(NcpNvRecords::open(BackendKind::Zigate, store));
        // Nothing queued goes out to a network the records have not
        // vouched for (the worker closes it when a session ends or starts).
        opts.traffic = Some(records.traffic());
        opts.traffic_hold = records.traffic_hold();
        if opts.watchdog_store.is_none() {
            opts.watchdog_store = Some(records.clone());
        }
        Backend {
            coordinator: Box::new(move |cfg, events| {
                let (coord, admin) = ZigateCoordinator::start(transport, clock, opts, cfg, events).expect("ZiGate worker thread");
                (Box::new(coord), Arc::new(admin))
            }),
            kv: records,
            radio: None,
            kind: BackendKind::Zigate,
            #[cfg(feature = "remote-radio")]
            remote: None,
        }
    }
}
