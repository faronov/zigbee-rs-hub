//! The NCP's Green Power Sink Table (`GP_SINK_TABLE_READ`,
//! `GP_SINK_TABLE_PUT`, spec 7.11): what a change of the radio takes along.

use std::time::Duration;

use zigbee_zrhp::codec::List;
use zigbee_zrhp::msg::gp::{GpSinkTablePut, GpSinkTablePutRsp, GpSinkTableRead, GpSinkTableReadRsp};
use zigbee_zrhp::records::{GpSinkRecord, Record};
use zigbee_zrhp::types::Status;

use crate::driver::{CallOpts, Error};
use crate::lifecycle::Hub;

/// The table is written to flash before the answer.
const TIMEOUT: Duration = Duration::from_secs(5);

impl Hub {
    /// Every entry, page by page.
    pub fn gp_sink_read(&self) -> Result<Vec<GpSinkRecord>, Error> {
        let mut out = Vec::new();
        loop {
            let r = self.client().call(&GpSinkTableRead { start: out.len() as u8 }, CallOpts::timeout(TIMEOUT))?;
            let page = r.body::<GpSinkTableReadRsp>().map_err(|_| Error::Codec)?;
            let before = out.len();
            for r in page.records.iter() {
                if let Record::GpSink(e) = r {
                    out.push(e);
                }
            }
            if out.len() == before || out.len() >= usize::from(page.total) {
                return Ok(out);
            }
        }
    }

    /// Imports one entry without GP Pairing; `false`: it is there already.
    pub fn gp_sink_put(&self, record: GpSinkRecord) -> Result<bool, Error> {
        let records = [Record::GpSink(record)];
        let put = GpSinkTablePut { flags: 0, records: List::new(&records) };
        let r = self.client().call(&put, CallOpts::timeout(TIMEOUT))?;
        let r = r.body::<GpSinkTablePutRsp>().map_err(|_| Error::Codec)?;
        match r.statuses.iter().next() {
            Some(Status::Success) => Ok(true),
            Some(Status::AlreadyExists) => Ok(false),
            Some(s) => Err(Error::Status(s)),
            None => Err(Error::Codec),
        }
    }
}
