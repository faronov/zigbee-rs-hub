//! [`ZigateAdmin`]: [`NetworkAdmin`] for the admin job threads. Each call
//! is a job for the worker, which owns the radio's UART; the caller waits
//! for its answer. Jobs go before queued requests; while a job runs the
//! worker keeps reading the radio and passing its events on.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use hub_coord::{
    BackupItem, BackupSink, CoordError, CoordStatus, Diagnostics, EnergyChannel, FormParams,
    NetworkAdmin, NetworkParams, TablesRead,
};

use super::worker::{Msg, Shared};

/// What an admin job does.
#[derive(Debug, Clone)]
pub(crate) enum Op {
    Form(FormParams),
    /// With the network the caller decided on ([`hub_coord::Expected`]).
    LeaveReset(Option<hub_coord::Expected>),
    EnergyScan {
        mask: u32,
        exp: u8,
    },
    Tables {
        routes: bool,
    },
    Zdo {
        nwk: u16,
        cluster: u16,
        zdp: Vec<u8>,
        t: Duration,
    },
    Diagnostics,
    Backup {
        keys: bool,
    },
}

/// The answer to an [`Op`].
#[derive(Debug)]
pub(crate) enum Answer {
    /// The network formed and the radio as the formation left it.
    Form(Result<(NetworkParams, hub_coord::Made), CoordError>),
    /// A network reset: the radio as it left it (the session after the
    /// radio's restart, no network).
    Left(Result<hub_coord::Made, CoordError>),
    Energy(Result<Vec<EnergyChannel>, CoordError>),
    Tables(TablesRead),
    Zdo(Result<Vec<u8>, CoordError>),
    Diagnostics(Diagnostics),
    Backup(Result<Vec<BackupItem>, CoordError>),
}

/// Where the worker puts an [`Answer`].
#[derive(Default)]
pub(crate) struct Slot {
    answer: Mutex<Option<Answer>>,
    ready: Condvar,
}

impl Slot {
    pub(crate) fn answer(&self, a: Answer) {
        *self.answer.lock().unwrap() = Some(a);
        self.ready.notify_all();
    }

    /// The answer, or `None` once the worker has stopped without one.
    fn wait(&self, shared: &Shared) -> Option<Answer> {
        let mut a = self.answer.lock().unwrap();
        loop {
            if let Some(a) = a.take() {
                return Some(a);
            }
            if shared.stopped.load(Ordering::SeqCst) {
                return None;
            }
            a = self
                .ready
                .wait_timeout(a, Duration::from_millis(200))
                .unwrap()
                .0;
        }
    }
}

/// A job and where its answer goes.
pub(crate) struct Job {
    pub(crate) op: Op,
    pub(crate) slot: Arc<Slot>,
    /// Only in this session ([`NetworkAdmin::form_in`]); checked by the
    /// worker right before the job runs.
    pub(crate) epoch: Option<u32>,
}

impl Job {
    /// The answer of a job that cannot run.
    pub(crate) fn fail(self, e: CoordError) {
        let a = match self.op {
            Op::Form(_) => Answer::Form(Err(e)),
            Op::LeaveReset(_) => Answer::Left(Err(e)),
            Op::EnergyScan { .. } => Answer::Energy(Err(e)),
            Op::Tables { routes } => Answer::Tables(TablesRead {
                neighbors: Err(e.clone()),
                children: Err(e.clone()),
                routes: routes.then_some(Err(e)),
            }),
            Op::Zdo { .. } => Answer::Zdo(Err(e)),
            Op::Diagnostics => Answer::Diagnostics(Diagnostics {
                errors: vec![e.to_string()],
                ..Diagnostics::default()
            }),
            Op::Backup { .. } => Answer::Backup(Err(e)),
        };
        self.slot.answer(a);
    }
}

/// Network administration of a ZiGate (design §2.6): forming, the network
/// reset, energy scans, the coordinator's tables, ZDO requests,
/// diagnostics and the backup export. Restore, install codes, channel
/// changes, TX power and NCP firmware updates are not offered yet
/// (`docs/zigate-backend.md`).
#[derive(Clone)]
pub struct ZigateAdmin {
    pub(crate) shared: Arc<Shared>,
}

impl ZigateAdmin {
    fn run(&self, op: Op) -> Option<Answer> {
        self.run_in(op, None)
    }

    fn run_in(&self, op: Op, epoch: Option<u32>) -> Option<Answer> {
        let slot = Arc::new(Slot::default());
        let job = Job {
            op,
            slot: slot.clone(),
            epoch,
        };
        if let Err(Msg::Admin(job)) = self.shared.inbox.send(Msg::Admin(job)) {
            job.fail(CoordError::LinkDown);
        }
        slot.wait(&self.shared)
    }
}

fn stopped<T>() -> Result<T, CoordError> {
    Err(CoordError::described(
        CoordError::LinkDown,
        "ZiGate backend stopped",
    ))
}

impl NetworkAdmin for ZigateAdmin {
    fn status(&self) -> Option<CoordStatus> {
        Some(self.shared.status.lock().unwrap().clone())
    }

    fn form_in(&self, epoch: u32, p: FormParams) -> Result<NetworkParams, CoordError> {
        self.form_made_in(epoch, p).map(|(n, _)| n)
    }

    /// What the formation made, as the job that formed saw it.
    fn form_made_in(
        &self,
        epoch: u32,
        p: FormParams,
    ) -> Result<(NetworkParams, hub_coord::Made), CoordError> {
        match self.run_in(Op::Form(p), Some(epoch)) {
            Some(Answer::Form(r)) => r,
            _ => stopped(),
        }
    }

    fn leave_reset_in(
        &self,
        epoch: u32,
        _announce: bool,
        expect: Option<hub_coord::Expected>,
    ) -> Result<hub_coord::Made, CoordError> {
        match self.run_in(Op::LeaveReset(expect), Some(epoch)) {
            Some(Answer::Left(r)) => r,
            _ => stopped(),
        }
    }

    /// The ZiGate picks the PAN ID and the network key itself: a request
    /// that names either is refused; the extended PAN ID and the channel
    /// mask are applied.
    fn form(&self, p: FormParams) -> Result<NetworkParams, CoordError> {
        match self.run(Op::Form(p)) {
            Some(Answer::Form(r)) => r.map(|(n, _)| n),
            _ => stopped(),
        }
    }

    /// `0x0012` erases the radio's persistent data and restarts it; no NWK
    /// leave is announced (`announce` has no effect).
    fn leave_reset(&self, _announce: bool) -> Result<(), CoordError> {
        match self.run(Op::LeaveReset(None)) {
            Some(Answer::Left(r)) => r.map(|_| ()),
            _ => stopped(),
        }
    }

    fn energy_scan(&self, mask: u32, exp: u8) -> Result<Vec<EnergyChannel>, CoordError> {
        match self.run(Op::EnergyScan { mask, exp }) {
            Some(Answer::Energy(r)) => r,
            _ => stopped(),
        }
    }

    fn watchdog(&self) -> Option<hub_coord::watchdog::WatchdogReport> {
        self.shared.watchdog.lock().unwrap().clone()
    }

    fn coordinator_tables(&self, routes: bool) -> TablesRead {
        match self.run(Op::Tables { routes }) {
            Some(Answer::Tables(t)) => t,
            _ => TablesRead {
                neighbors: stopped(),
                children: stopped(),
                routes: routes.then(stopped),
            },
        }
    }

    fn zdo_request(
        &self,
        nwk: u16,
        cluster: u16,
        zdp: &[u8],
        t: Duration,
    ) -> Result<Vec<u8>, CoordError> {
        if zdp.is_empty() {
            return Err(CoordError::Other(
                "no ZDP transaction sequence number".into(),
            ));
        }
        let op = Op::Zdo {
            nwk,
            cluster,
            zdp: zdp.to_vec(),
            t,
        };
        match self.run(op) {
            Some(Answer::Zdo(r)) => r,
            _ => stopped(),
        }
    }

    fn diagnostics(&self, _groups: u8, _reset: bool) -> Diagnostics {
        match self.run(Op::Diagnostics) {
            Some(Answer::Diagnostics(d)) => d,
            _ => Diagnostics {
                errors: vec!["ZiGate backend stopped".into()],
                ..Diagnostics::default()
            },
        }
    }

    fn backup_export(&self, keys: bool, sink: &mut dyn BackupSink) -> Result<(), CoordError> {
        match self.run(Op::Backup { keys }) {
            Some(Answer::Backup(Ok(items))) => items.iter().try_for_each(|i| sink.item(i)),
            Some(Answer::Backup(Err(e))) => Err(e),
            _ => stopped(),
        }
    }
}
