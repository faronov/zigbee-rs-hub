//! [`EzspAdmin`]: [`NetworkAdmin`] for the admin job threads. Each call is
//! a job for the worker, which owns the NCP link; the caller waits for its
//! answer. Jobs go before queued requests (they are not part of the
//! request order). While a job runs, the worker keeps reading the NCP and
//! passing its events on, but sends no queued request: scans, forming,
//! leaving and channel changes own the radio. A ZDO request only waits
//! for its answer, without holding the queue. A restore also resets the
//! NCP (a new session) where the stack must read its tokens again.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use hub_coord::install_code::PendingCode;
use hub_coord::{
    BackupItem, BackupSink, Beacon, ChannelChange, CoordError, CoordStatus, Diagnostics,
    EnergyChannel, FormParams, KeyRoom, NetworkAdmin, NetworkParams, RestoreBlob, RestoreEncoder,
    RestoreOptions, RestoreReport, RestoreStarts, TablesRead,
};

use super::backup::{BlobEncoder, Plan};
use super::worker::{Msg, Shared};

/// What an admin job does.
#[derive(Debug, Clone)]
pub(crate) enum Op {
    Form(FormParams),
    /// With the network the caller decided on ([`hub_coord::Expected`]).
    LeaveReset(Option<hub_coord::Expected>),
    BringUpStored,
    EnergyScan {
        mask: u32,
        exp: u8,
    },
    ActiveScan {
        mask: u32,
        exp: u8,
    },
    ChangeChannel(u8),
    SetTxPower(i8),
    Tables {
        routes: bool,
    },
    Zdo {
        nwk: u16,
        cluster: u16,
        zdp: Vec<u8>,
        t: Duration,
    },
    Diagnostics {
        reset: bool,
    },
    Backup {
        keys: bool,
    },
    RestoreCheck(Box<Plan>, RestoreOptions),
    /// With the network the restore must find ([`hub_coord::Expected`]).
    Restore(Box<Plan>, RestoreOptions, Option<hub_coord::Expected>),
    InstallCodeAdd {
        ieee: u64,
        key: [u8; 16],
        ttl: Duration,
    },
    InstallCodeRemove(u64),
    InstallCodes,
}

/// The answer to an [`Op`].
#[derive(Debug)]
pub(crate) enum Answer {
    /// The network formed and the radio as the formation left it.
    Form(Result<(NetworkParams, hub_coord::Made), CoordError>),
    Unit(Result<(), CoordError>),
    Energy(Result<Vec<EnergyChannel>, CoordError>),
    Beacons(Result<Vec<Beacon>, CoordError>),
    Channel(Result<ChannelChange, CoordError>),
    TxPower(Result<i8, CoordError>),
    Tables(TablesRead),
    Zdo(Result<Vec<u8>, CoordError>),
    Diagnostics(Diagnostics),
    Backup(Result<Vec<BackupItem>, CoordError>),
    Restore(Result<RestoreReport, CoordError>),
    /// A leave: the radio as it left it ([`hub_coord::Made`]).
    Left(Result<hub_coord::Made, CoordError>),
    Check(Result<RestoreStarts, CoordError>),
    Removed(Result<bool, CoordError>),
    Codes(Vec<PendingCode>),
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
            Op::RestoreCheck(..) => Answer::Check(Err(e)),
            Op::BringUpStored | Op::InstallCodeAdd { .. } => Answer::Unit(Err(e)),
            Op::InstallCodeRemove(_) => Answer::Removed(Err(e)),
            // The worker's table is gone with it.
            Op::InstallCodes => Answer::Codes(Vec::new()),
            Op::Backup { .. } => Answer::Backup(Err(e)),
            Op::Restore(..) => Answer::Restore(Err(e)),
            Op::EnergyScan { .. } => Answer::Energy(Err(e)),
            Op::ActiveScan { .. } => Answer::Beacons(Err(e)),
            Op::ChangeChannel(_) => Answer::Channel(Err(e)),
            Op::SetTxPower(_) => Answer::TxPower(Err(e)),
            Op::Tables { routes } => Answer::Tables(TablesRead {
                neighbors: Err(e.clone()),
                children: Err(e.clone()),
                routes: routes.then_some(Err(e)),
            }),
            Op::Zdo { .. } => Answer::Zdo(Err(e)),
            Op::Diagnostics { .. } => Answer::Diagnostics(Diagnostics {
                errors: vec![e.to_string()],
                ..Diagnostics::default()
            }),
        };
        self.slot.answer(a);
    }
}

/// Network administration of an EZSP NCP (design §2.6), backup and
/// restore included (`docs/ezsp-backend.md` "Backup and restore"). NCP
/// firmware update is not offered yet (follow-up: Gecko bootloader).
#[derive(Clone)]
pub struct EzspAdmin {
    pub(crate) shared: Arc<Shared>,
}

impl EzspAdmin {
    fn restore_in(
        &self,
        epoch: Option<u32>,
        expect: Option<hub_coord::Expected>,
        blob: RestoreBlob,
        o: RestoreOptions,
    ) -> Result<RestoreReport, CoordError> {
        let plan = Plan::decode(&blob.0)?;
        drop(blob);
        match self.run_in(Op::Restore(Box::new(plan), o, expect), epoch) {
            Some(Answer::Restore(r)) => r,
            _ => stopped(),
        }
    }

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
        "EZSP backend stopped",
    ))
}

impl NetworkAdmin for EzspAdmin {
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

    /// `leaveNetwork` resets nothing: the radio stays in `epoch`.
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

    fn bring_up_stored_in(&self, epoch: u32) -> Result<(), CoordError> {
        match self.run_in(Op::BringUpStored, Some(epoch)) {
            Some(Answer::Unit(r)) => r,
            _ => stopped(),
        }
    }

    fn form(&self, p: FormParams) -> Result<NetworkParams, CoordError> {
        match self.run(Op::Form(p)) {
            Some(Answer::Form(r)) => r.map(|(n, _)| n),
            _ => stopped(),
        }
    }

    /// `leaveNetwork`, which EmberZNet always announces (`announce` has
    /// no local variant here).
    fn leave_reset(&self, _announce: bool) -> Result<(), CoordError> {
        match self.run(Op::LeaveReset(None)) {
            Some(Answer::Left(r)) => r.map(|_| ()),
            _ => stopped(),
        }
    }

    /// `networkInit` of the network a session held
    /// ([`NetworkGate`](super::NetworkGate)), in the session: done once it
    /// is up and reported.
    fn bring_up_stored(&self) -> Result<(), CoordError> {
        match self.run(Op::BringUpStored) {
            Some(Answer::Unit(r)) => r,
            _ => stopped(),
        }
    }

    fn energy_scan(&self, mask: u32, exp: u8) -> Result<Vec<EnergyChannel>, CoordError> {
        match self.run(Op::EnergyScan { mask, exp }) {
            Some(Answer::Energy(r)) => r,
            _ => stopped(),
        }
    }

    fn active_scan(&self, mask: u32, exp: u8) -> Result<Vec<Beacon>, CoordError> {
        match self.run(Op::ActiveScan { mask, exp }) {
            Some(Answer::Beacons(r)) => r,
            _ => stopped(),
        }
    }

    fn change_channel(&self, ch: u8) -> Result<ChannelChange, CoordError> {
        match self.run(Op::ChangeChannel(ch)) {
            Some(Answer::Channel(r)) => r,
            _ => stopped(),
        }
    }

    fn set_tx_power(&self, dbm: i8) -> Result<i8, CoordError> {
        match self.run(Op::SetTxPower(dbm)) {
            Some(Answer::TxPower(r)) => r,
            _ => stopped(),
        }
    }

    fn tx_power_setting(&self) -> Option<i8> {
        *self.shared.tx_power.lock().unwrap()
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

    fn watchdog(&self) -> Option<hub_coord::watchdog::WatchdogReport> {
        self.shared.watchdog.lock().unwrap().clone()
    }

    fn diagnostics(&self, _groups: u8, reset: bool) -> Diagnostics {
        match self.run(Op::Diagnostics { reset }) {
            Some(Answer::Diagnostics(d)) => d,
            _ => Diagnostics {
                errors: vec!["EZSP backend stopped".into()],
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

    fn restore_encoder(&self) -> Result<Box<dyn RestoreEncoder>, CoordError> {
        Ok(Box::<BlobEncoder>::default())
    }

    fn restore_check(&self, blob: &RestoreBlob, o: RestoreOptions) -> Result<(), CoordError> {
        self.restore_check_starts(blob, o).map(|_| ())
    }

    fn restore_check_starts(
        &self,
        blob: &RestoreBlob,
        o: RestoreOptions,
    ) -> Result<Option<RestoreStarts>, CoordError> {
        let plan = Plan::decode(&blob.0)?;
        match self.run(Op::RestoreCheck(Box::new(plan), o)) {
            Some(Answer::Check(r)) => r.map(Some),
            _ => stopped(),
        }
    }

    fn restore_key_room(&self, blob: &RestoreBlob) -> Result<Option<KeyRoom>, CoordError> {
        let plan = Plan::decode(&blob.0)?;
        let keys = plan
            .devices
            .iter()
            .filter(|(_, d)| d.link.is_some() && d.ieee != plan.ieee)
            .count();
        // As the restore: no key goes into a table whose size is not known.
        let size = self
            .status()
            .and_then(|s| s.caps?.tables.link_keys)
            .unwrap_or(0)
            .min(255);
        Ok(Some(KeyRoom {
            keys,
            fit: Some(keys.min(size.into())),
            update: false,
        }))
    }

    fn backup_restore(
        &self,
        blob: RestoreBlob,
        o: RestoreOptions,
    ) -> Result<RestoreReport, CoordError> {
        self.restore_in(None, None, blob, o)
    }

    fn backup_restore_in(
        &self,
        generation: u32,
        expect: hub_coord::Expected,
        blob: RestoreBlob,
        o: RestoreOptions,
    ) -> Result<RestoreReport, CoordError> {
        self.restore_in(Some(generation), Some(expect), blob, o)
    }

    /// A transient key of the device (`importTransientKey`) while joining
    /// is open: imported now when it is, else when it opens
    /// (`docs/install-codes.md`).
    fn install_code_add(&self, ieee: u64, key: [u8; 16], ttl: Duration) -> Result<(), CoordError> {
        match self.run(Op::InstallCodeAdd { ieee, key, ttl }) {
            Some(Answer::Unit(r)) => r,
            _ => stopped(),
        }
    }

    fn install_code_remove(&self, ieee: u64) -> Result<bool, CoordError> {
        match self.run(Op::InstallCodeRemove(ieee)) {
            Some(Answer::Removed(r)) => r,
            _ => stopped(),
        }
    }

    fn install_codes(&self) -> Result<Vec<PendingCode>, CoordError> {
        match self.run(Op::InstallCodes) {
            Some(Answer::Codes(c)) => Ok(c),
            _ => stopped(),
        }
    }
}
