//! Devices the NCP already knows: its `DEVICE` table (`TBL_READ`, spec 8.5),
//! its children (`DIAG_GET_CHILDREN`) and neighbors (`DIAG_GET_NEIGHBORS`),
//! plus the host store's device records. The hub imports them when it
//! adopted a network whose devices joined before it (no join event).

use std::time::Duration;

use hub_vecmap::VecMap;
use zigbee_zrhp::types::Status;
use zigbee_zrhp::msg::diag::{DiagGetChildren, DiagGetChildrenRsp, DiagGetNeighbors, DiagGetNeighborsRsp};
use zigbee_zrhp::msg::ids;
use zigbee_zrhp::msg::tables::{TblRead, TblReadRsp};
use zigbee_zrhp::records::{Record, device_flags, record_type};

use crate::driver::{CallOpts, Client, Error, Message, encode_body};
use crate::lifecycle::Hub;
use crate::store::state::device_flags as store_flags;

/// [`NcpDevice::sources`] bits.
pub mod source {
    /// The NCP's `DEVICE` table.
    pub const TABLE: u8 = 0x01;
    /// A child of the coordinator.
    pub const CHILD: u8 = 0x02;
    /// A neighbor of the coordinator.
    pub const NEIGHBOR: u8 = 0x04;
    /// A device record of the host store.
    pub const STORE: u8 = 0x08;
}

/// Neighbor relationship "previous child" (the device has a new parent or
/// left): not evidence that it is on the network.
const PREVIOUS_CHILD: u8 = 4;
const NO_NWK: u16 = 0xFFFF;
/// Bound on pages per source (255 entries per page at most).
const MAX_PAGES: usize = 64;

/// One device of the inventory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NcpDevice {
    /// IEEE address (little-endian bytes, as on the wire).
    pub ieee: [u8; 8],
    /// Short address (`FFFF` unknown).
    pub nwk: u16,
    /// MAC capability, if a source knows it.
    pub capability: Option<u8>,
    /// Neighbor-table device type (0 coordinator, 1 router, 2 end device).
    pub device_type: Option<u8>,
    /// [`source`] bits.
    pub sources: u8,
}

/// Result of [`Hub::ncp_devices`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Inventory {
    /// Devices by IEEE, the coordinator excluded.
    pub devices: Vec<NcpDevice>,
    /// Requests the NCP answered `UNSUPPORTED_COMMAND`.
    pub unsupported: Vec<u16>,
}

fn add(map: &mut VecMap<[u8; 8], NcpDevice>, ieee: [u8; 8], nwk: u16, src: u8) -> &mut NcpDevice {
    let d = map.entry(ieee).or_insert(NcpDevice { ieee, nwk: NO_NWK, capability: None, device_type: None, sources: 0 });
    // Children and neighbors are live; they win over a table's address.
    if nwk < 0xFFF8 && (d.nwk == NO_NWK || src & (source::CHILD | source::NEIGHBOR) != 0) {
        d.nwk = nwk;
    }
    d.sources |= src;
    d
}

/// `Ok(false)` when the NCP does not implement the request.
fn supported<T>(r: Result<T, Error>, id: u16, out: &mut Inventory) -> Result<Option<T>, Error> {
    match r {
        Ok(v) => Ok(Some(v)),
        Err(Error::Status(Status::UnsupportedCommand)) => {
            out.unsupported.push(id);
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

/// The NCP's three sources, read one request at a time: the caller sends
/// [`request`](Self::request) and hands its outcome to
/// [`answer`](Self::answer) until there is none left ([`read`] blocking on
/// each answer, the coordinator's pump polling a ticket).
pub struct Reader {
    out: Inventory,
    map: VecMap<[u8; 8], NcpDevice>,
    stage: Stage,
    /// Pages read of the current source.
    pages: usize,
}

#[derive(Clone, Copy)]
enum Stage {
    Table { cursor: u16 },
    Children { start: u8 },
    Neighbors { start: u8 },
    Done,
}

impl Default for Reader {
    fn default() -> Self {
        Self { out: Inventory::default(), map: VecMap::new(), stage: Stage::Table { cursor: 0 }, pages: 0 }
    }
}

impl Reader {
    /// The next request (message ID, payload), `None` once every source is
    /// read.
    pub fn request(&self) -> Option<(u16, Vec<u8>)> {
        let r = match self.stage {
            Stage::Table { cursor } => (ids::TBL_READ, encode_body(&TblRead { table: record_type::DEVICE, cursor, max: 16 })),
            Stage::Children { start } => (ids::DIAG_GET_CHILDREN, encode_body(&DiagGetChildren { start })),
            Stage::Neighbors { start } => (ids::DIAG_GET_NEIGHBORS, encode_body(&DiagGetNeighbors { start })),
            Stage::Done => return None,
        };
        // These bodies always encode.
        Some((r.0, r.1.ok()?))
    }

    /// The outcome of the last [`request`](Self::request): a link failure
    /// or an undecodable answer ends the read with that error.
    pub fn answer(&mut self, r: Result<Message, Error>) -> Result<(), Error> {
        let (id, next) = match self.stage {
            Stage::Table { .. } => (ids::TBL_READ, Stage::Children { start: 0 }),
            Stage::Children { .. } => (ids::DIAG_GET_CHILDREN, Stage::Neighbors { start: 0 }),
            Stage::Neighbors { .. } => (ids::DIAG_GET_NEIGHBORS, Stage::Done),
            Stage::Done => return Ok(()),
        };
        let Some(rsp) = supported(r, id, &mut self.out)? else {
            self.next_source(next);
            return Ok(());
        };
        let more = match self.stage {
            Stage::Table { .. } => {
                let body: TblReadRsp = rsp.body()?;
                for e in body.entries.iter() {
                    if let Record::Device(d) = e.record {
                        let nwk = if d.flags & device_flags::NWK_VALID != 0 { d.nwk } else { NO_NWK };
                        let dev = add(&mut self.map, d.ieee.0, nwk, source::TABLE);
                        if let Some(c) = d.child {
                            dev.capability = Some(c.capability);
                        }
                    }
                }
                (body.next_cursor != 0xFFFF && !body.entries.is_empty()).then_some(Stage::Table { cursor: body.next_cursor })
            }
            Stage::Children { start } => {
                let body: DiagGetChildrenRsp = rsp.body()?;
                let n = body.entries.len();
                for c in body.entries.iter() {
                    add(&mut self.map, c.ieee.0, c.nwk, source::CHILD).capability = Some(c.capability);
                }
                let start = start.saturating_add(n as u8);
                (n != 0 && start < body.total).then_some(Stage::Children { start })
            }
            Stage::Neighbors { start } => {
                let body: DiagGetNeighborsRsp = rsp.body()?;
                let n = body.entries.len();
                for nb in body.entries.iter().filter(|nb| nb.relationship != PREVIOUS_CHILD) {
                    add(&mut self.map, nb.ieee.0, nb.nwk, source::NEIGHBOR).device_type = Some(nb.device_type);
                }
                let start = start.saturating_add(n as u8);
                (n != 0 && start < body.total).then_some(Stage::Neighbors { start })
            }
            Stage::Done => None,
        };
        self.pages += 1;
        match more {
            Some(stage) if self.pages < MAX_PAGES => self.stage = stage,
            _ => self.next_source(next),
        }
        Ok(())
    }

    fn next_source(&mut self, next: Stage) {
        self.stage = next;
        self.pages = 0;
    }

    /// The NCP's devices read.
    pub fn finish(mut self) -> Inventory {
        self.out.devices = self.map.into_values().collect();
        self.out
    }
}

/// Reads the three NCP sources.
pub fn read(client: &Client, opts: CallOpts) -> Result<Inventory, Error> {
    let mut reader = Reader::default();
    while let Some((id, payload)) = reader.request() {
        reader.answer(client.call_raw(id, &payload, opts).map(|o| o.reply))?;
    }
    Ok(reader.finish())
}

impl Hub {
    /// Every device the NCP and the host store know, except the
    /// coordinator and devices without a usable IEEE address. Sources the
    /// NCP does not implement are listed in [`Inventory::unsupported`].
    pub fn ncp_devices(&self) -> Result<Inventory, Error> {
        Ok(self.inventory_finish(read(self.client(), inventory_opts())?))
    }

    /// The NCP's devices ([`Reader::finish`]) with the store's, the
    /// coordinator and devices without a usable address left out.
    pub(crate) fn inventory_finish(&self, mut inv: Inventory) -> Inventory {
        // Inserted, not collected: collecting sorts with code of its own.
        let mut map: VecMap<[u8; 8], NcpDevice> = VecMap::new();
        for d in inv.devices.drain(..) {
            map.insert(d.ieee, d);
        }
        for r in self.store_state().devices.values().filter(|r| r.flags & store_flags::LEFT == 0) {
            let nwk = r.nwk;
            add(&mut map, r.ieee, nwk, source::STORE).capability.get_or_insert(r.capability);
        }
        let own = self.client().session().and_then(|s| s.info.as_ref().map(|i| i.ieee_active));
        inv.devices = map
            .into_values()
            .filter(|d| Some(d.ieee) != own && d.ieee != [0; 8] && d.ieee != [0xFF; 8])
            .collect();
        inv
    }
}

/// The options of the inventory's requests.
pub(crate) fn inventory_opts() -> CallOpts {
    CallOpts::timeout(Duration::from_secs(5))
}
