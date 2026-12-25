//! The link keys a restore leaves behind.
//!
//! `BKP_RESTORE_*` stages 64 device link keys on the zigbee-rs NCPs up to
//! 0.1.13; the others come back as "host-backed" (note 1), but those NCPs
//! page nothing from the host: the trust center does not have them
//! (faronov/zigbee-rs#163). [`left`] keeps them, [`Hub::link_keys_in`]
//! tells which devices the trust center has a key of, and
//! [`Hub::write_link_keys_in`] writes the others with `TBL_PUSH`.

use hub_coord::{BackupLinkKey, LeftKey, LinkKeyTable};
use zigbee_zrhp::codec::{List, Reader};
use zigbee_zrhp::msg::tables::{TblPush, TblPushRsp, TblRead, TblReadRsp, TblStats, TblStatsRsp};
use zigbee_zrhp::records::{DeviceRecord, LinkBlock, Record, device_flags, record_type};
use zigbee_zrhp::types::{Ieee, Status};

use crate::driver::{CallOpts, Error};
use crate::lifecycle::{Hub, RestoreReport};

/// `SYS_NEGOTIATE` capability bit 28, ahead of the pinned `zigbee-zrhp`:
/// `TBL_PUSH` keeps the origin, state and incoming frame counter of a link
/// key, stores the keys of one request with one journal write, and leaves a
/// device the NCP has a key of as it is (`CONFLICT` for another key).
pub const LINK_KEY_BATCH: u64 = 1 << 28;
/// Keys of one `TBL_PUSH` with [`LINK_KEY_BATCH`] (some 330 bytes).
const BATCH: usize = 8;
/// The restore note "host-backed" (spec 9.4).
const HOST_BACKED: u8 = 1;
/// Bound on the pages of a table read.
const MAX_PAGES: usize = 1024;

/// The keys of `tlvs` the NCP reported as not taken. Those the commit
/// counted without a note (it could not store them) are not known: all of
/// them are left then, and what the NCP has is found in its table.
pub(crate) fn left(tlvs: &[&[u8]], report: &RestoreReport) -> Vec<LeftKey> {
    let noted: Vec<u16> = report.notes.iter().filter(|n| n.1 == HOST_BACKED).map(|n| n.0).collect();
    if report.link_keys_host_backed == 0 && noted.is_empty() {
        return Vec::new();
    }
    let all = usize::from(report.link_keys_host_backed) != noted.len();
    let mut keys = Vec::new();
    for (i, tlv) in tlvs.iter().enumerate() {
        if !all && !noted.iter().any(|n| usize::from(*n) == i) {
            continue;
        }
        if let Ok(Record::Device(DeviceRecord { ieee, link: Some(l), .. })) = Reader::new(tlv).read::<Record>() {
            keys.push(LeftKey {
                ieee: ieee.0,
                link: BackupLinkKey {
                    key: l.key,
                    key_seq: l.key_seq,
                    attrs: l.attrs,
                    origin: l.origin,
                    tx_counter: l.tx_counter,
                    rx_floor: l.rx_floor,
                },
            });
        }
    }
    keys
}

fn record(k: &LeftKey) -> Record<'static> {
    Record::Device(DeviceRecord {
        ieee: Ieee(k.ieee),
        nwk: 0xFFFF,
        flags: device_flags::LINK,
        child: None,
        link: Some(LinkBlock {
            key: k.link.key,
            key_seq: k.link.key_seq,
            attrs: k.link.attrs,
            origin: k.link.origin,
            tx_counter: k.link.tx_counter,
            rx_floor: k.link.rx_floor,
        }),
    })
}

impl Hub {
    /// Keys one [`write_link_keys_in`](Self::write_link_keys_in) takes: one
    /// (each costs a journal write, up to 0.5 s in which the radio misses
    /// frames), or [`BATCH`] with [`LINK_KEY_BATCH`].
    pub fn link_key_batch(&self) -> usize {
        if self.ncp_has(LINK_KEY_BATCH) { BATCH } else { 1 }
    }

    /// The devices of the trust center's table (`TBL_STATS`, `TBL_READ`) in
    /// session `session`. With the key export locked the NCP does not say
    /// which it has a key of: all of them count as known, so that none is
    /// overwritten.
    pub fn link_keys_in(&self, session: u32) -> Result<LinkKeyTable, Error> {
        let bound = CallOpts { session: Some(session), ..CallOpts::default() };
        let c = self.client();
        let locked = self.ncp_status()?.flags & 0x01 != 0;
        let rsp = c.call(&TblStats { table: record_type::DEVICE }, bound)?;
        let stats: TblStatsRsp = rsp.body()?;
        let mut out = LinkKeyTable { free: usize::from(stats.capacity.saturating_sub(stats.used)), ..Default::default() };
        let mut cursor = 0;
        for _ in 0..MAX_PAGES {
            let rsp = c.call(&TblRead { table: record_type::DEVICE, cursor, max: 16 }, bound)?;
            let page: TblReadRsp = rsp.body()?;
            let mut n = 0;
            for e in page.entries.iter() {
                n += 1;
                if let Record::Device(d) = e.record {
                    let list = if locked || d.link.is_some() { &mut out.known } else { &mut out.unknown };
                    list.push(d.ieee.0);
                }
            }
            if page.next_cursor == 0xFFFF || n == 0 {
                return Ok(out);
            }
            cursor = page.next_cursor;
        }
        Err(Error::Other("the NCP's device table does not end".into()))
    }

    /// `TBL_PUSH` of `keys` in session `session`; the status of each.
    pub fn write_link_keys_in(&self, session: u32, keys: &[LeftKey]) -> Result<Vec<Status>, Error> {
        let records: Vec<Record<'static>> = keys.iter().map(record).collect();
        let push = TblPush { table: record_type::DEVICE, flags: 0, records: List::new(&records) };
        let rsp = self.client().call(&push, CallOpts { session: Some(session), ..CallOpts::default() })?;
        let r: TblPushRsp = rsp.body()?;
        let mut out: Vec<Status> = r.results.iter().map(|x| x.status).collect();
        // One the NCP did not answer for was not taken.
        out.resize(keys.len(), Status::Failure);
        Ok(out)
    }
}
