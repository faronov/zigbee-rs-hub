//! What the hub does with a ZRHP DATA payload from the NCP: the batch is
//! validated and split into messages (`zigbee-zrhp`), and each message goes
//! through the hub's decoders (`hub-ncp`): the coordinator events, the
//! responses and events its driver, lifecycle, network operations, inventory
//! and firmware update read, and a backup record stream.

use hub_coord::{BackupItem, BackupSink, CoordError};
use hub_ncp::driver::Message;
use hub_ncp::zrhp::msg::{
    Batch, backup, data, diag, firmware, gp, log, network, security, system, tables,
};
use hub_ncp::zrhp::records::{RawRecords, Record};

struct Sink(usize);

impl BackupSink for Sink {
    fn item(&mut self, _: &BackupItem) -> Result<(), CoordError> {
        self.0 += 1;
        Ok(())
    }
}

macro_rules! decode_all {
    ($m:expr; $($t:ty),* $(,)?) => {
        $(
            let _ = $m.decode::<$t>();
            let _ = $m.body::<$t>();
        )*
    };
}

/// One message as the hub takes it.
pub fn message(m: &Message) {
    let _ = m.status();
    let _ = hub_ncp::coord::convert::coord_event(m, std::time::Instant::now());
    let _ = hub_ncp::coord::scan_progress(m);
    decode_all!(m;
        system::EvtNcpReady, system::SysNegotiateRsp<'_>, system::SysGetInfoRsp<'_>,
        system::SysGetStatusRsp, system::SysSetConfigRsp<'_>, system::EvtFatal<'_>,
        system::EvtIndicationsDropped,
        firmware::FwGetSlotsRsp<'_>, firmware::FwBeginRsp, firmware::FwWriteRsp, firmware::FwFinishRsp,
        tables::TblReadRsp<'_>, tables::TblSyncRsp,
        diag::DiagGetChildrenRsp<'_>, diag::DiagGetNeighborsRsp<'_>, diag::DiagGetRoutesRsp<'_>,
        diag::DiagGetCountersRsp<'_>,
        security::SecGetFrameCountersRsp, security::SecGetNetworkKeyRsp, security::EvtFcCheckpoint,
        network::NwkGetInfoRsp, network::NwkInitRsp, network::NwkSetTxPowerRsp,
        network::NwkActiveScanRsp<'_>, network::EvtNetworkState, network::EvtChannelChanged,
        network::EvtDeviceJoined, network::EvtDeviceAuthorized, network::EvtDeviceLeft,
        network::EvtAddressChanged, network::EvtPermitJoinState, network::EvtEnergyScanResult<'_>,
        network::EvtChildPoll,
        log::EvtLogRecord<'_>, log::EvtLogDropped,
        backup::BkpExportBeginRsp, backup::BkpRestoreBeginRsp, backup::BkpRestorePutRsp,
        backup::BkpRestoreCommitRsp,
        data::EvtApsDataIndication<'_>,
        gp::EvtGpFrame<'_>, gp::EvtGpCommissioning,
    );
    record_stream(&m.payload);
}

/// A backup record stream (`BKP_EXPORT_*`), as the backup export reads it.
pub fn record_stream(stream: &[u8]) {
    let _ = hub_ncp::coord::export_items(stream, &mut Sink(0));
    for (_, tlv) in RawRecords::new(stream).flatten() {
        let _ = hub_ncp::zrhp::codec::Reader::new(tlv).read::<Record>();
    }
}

/// A DATA payload: the batch, then every message.
pub fn payload(p: &[u8]) {
    let Ok(batch) = Batch::parse(p) else {
        return;
    };
    for raw in batch.iter() {
        message(&Message {
            kind: raw.header.kind,
            msg_id: raw.header.msg_id,
            tid: raw.header.tid,
            payload: raw.payload.to_vec(),
        });
    }
}
