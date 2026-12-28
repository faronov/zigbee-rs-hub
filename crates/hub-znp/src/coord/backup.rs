//! The ZNP backend's restore data: [`BackupItem`]s in a compact binary
//! encoding ([`BlobEncoder`], the [`RestoreBlob`] of
//! [`NetworkAdmin::backup_restore`](hub_coord::NetworkAdmin::backup_restore)),
//! and the checked [`Plan`] the worker restores from it. The blob holds
//! keys: it is never logged, and [`Plan`]'s `Debug` leaves them out.

use hub_coord::{
    BackendKind, BackupChild, BackupDevice, BackupItem, BackupLinkKey, Code, CoordError, Kind,
    RestoreBlob, RestoreEncoder,
};

use crate::types::Status;
use crate::wire::{DecodeError, Reader, Writer};

const NODE: u8 = 1;
const NETWORK: u8 = 2;
const NETWORK_KEY: u8 = 3;
const TC_LINK_KEY: u8 = 4;
const ZSTACK_TCLK_SEED: u8 = 5;
const DEVICE: u8 = 6;
/// An item a Z-Stack restore does not use (kept: notes name items by index).
const SKIPPED: u8 = 7;
/// The root key of EmberZNet's hashed link keys is in the backup.
const EMBER_ROOT: u8 = 8;

fn write_item(w: &mut Writer, item: &BackupItem) {
    match *item {
        BackupItem::Node {
            ieee,
            ieee_override,
        } => {
            w.u8(NODE);
            w.bytes(&ieee);
            w.bool(ieee_override);
        }
        BackupItem::Network {
            pan_id,
            ext_pan_id,
            channel,
            channel_mask,
            nwk_update_id,
            nwk_manager,
            security_level,
            tx_power,
        } => {
            w.u8(NETWORK);
            w.u16(pan_id);
            w.bytes(&ext_pan_id);
            w.u8(channel);
            w.u32(channel_mask);
            w.u8(nwk_update_id);
            w.u16(nwk_manager);
            w.u8(security_level);
            w.bool(tx_power.is_some());
            w.i8(tx_power.unwrap_or(0));
        }
        BackupItem::NetworkKey {
            key,
            seq,
            tx_counter,
            ..
        } => {
            w.u8(NETWORK_KEY);
            w.bytes(&key);
            w.u8(seq);
            w.u32(tx_counter);
        }
        BackupItem::TcLinkKey { tx_counter, .. } => {
            // Z-Stack 3's global TCLK is the build's ZigBeeAlliance09; only
            // the counter is a floor for the devices' key counters.
            w.u8(TC_LINK_KEY);
            w.u32(tx_counter);
        }
        BackupItem::ZstackTclkSeed(seed) => {
            w.u8(ZSTACK_TCLK_SEED);
            w.bytes(&seed);
        }
        // The key itself is of no use to Z-Stack, which hashes in another way.
        BackupItem::HashedTclkSeed(root) => {
            w.u8(if root == [0; 16] { SKIPPED } else { EMBER_ROOT })
        }
        // Another stack's parameters: nothing a Z-Stack restore uses.
        BackupItem::RsParams { .. } => w.u8(SKIPPED),
        BackupItem::Device(d) => {
            w.u8(DEVICE);
            w.bytes(&d.ieee);
            w.bool(d.nwk.is_some());
            w.u16(d.nwk.unwrap_or(0xFFFE));
            w.bool(d.is_child);
            w.bool(d.child.is_some());
            let c = d.child.unwrap_or(BackupChild {
                capability: 0,
                timeout_exp: 0,
            });
            w.u8(c.capability);
            w.u8(c.timeout_exp);
            w.bool(d.link.is_some());
            if let Some(l) = d.link {
                w.bytes(&l.key);
                w.u32(l.tx_counter);
                w.u32(l.rx_floor);
            }
        }
    }
}

/// One decoded item of the blob.
enum Item {
    Node([u8; 8]),
    Network {
        pan_id: u16,
        ext_pan_id: [u8; 8],
        channel: u8,
        channel_mask: u32,
        nwk_update_id: u8,
        nwk_manager: u16,
        security_level: u8,
        tx_power: Option<i8>,
    },
    NetworkKey([u8; 16], u8, u32),
    TcCounter(u32),
    Seed([u8; 16]),
    Device(BackupDevice),
    Skipped,
    EmberRoot,
}

fn read_item(r: &mut Reader<'_>) -> Result<Item, DecodeError> {
    Ok(match r.u8()? {
        NODE => {
            let ieee = r.array()?;
            r.bool()?;
            Item::Node(ieee)
        }
        NETWORK => Item::Network {
            pan_id: r.u16()?,
            ext_pan_id: r.array()?,
            channel: r.u8()?,
            channel_mask: r.u32()?,
            nwk_update_id: r.u8()?,
            nwk_manager: r.u16()?,
            security_level: r.u8()?,
            tx_power: {
                let some = r.bool()?;
                let p = r.i8()?;
                some.then_some(p)
            },
        },
        NETWORK_KEY => Item::NetworkKey(r.array()?, r.u8()?, r.u32()?),
        TC_LINK_KEY => Item::TcCounter(r.u32()?),
        ZSTACK_TCLK_SEED => Item::Seed(r.array()?),
        SKIPPED => Item::Skipped,
        EMBER_ROOT => Item::EmberRoot,
        DEVICE => {
            let ieee = r.array()?;
            let has_nwk = r.bool()?;
            let nwk = r.u16()?;
            let is_child = r.bool()?;
            let has_child = r.bool()?;
            let child = BackupChild {
                capability: r.u8()?,
                timeout_exp: r.u8()?,
            };
            let link = if r.bool()? {
                Some(BackupLinkKey {
                    key: r.array()?,
                    key_seq: 0,
                    attrs: 2,
                    origin: 3,
                    tx_counter: r.u32()?,
                    rx_floor: r.u32()?,
                })
            } else {
                None
            };
            Item::Device(BackupDevice {
                ieee,
                nwk: has_nwk.then_some(nwk),
                is_child,
                child: has_child.then_some(child),
                link,
            })
        }
        _ => return Err(DecodeError::Invalid("backup item type")),
    })
}

/// Builds the ZNP backend's [`RestoreBlob`].
#[derive(Default)]
pub struct BlobEncoder {
    blob: Vec<u8>,
}

impl RestoreEncoder for BlobEncoder {
    fn push(&mut self, item: &BackupItem) -> Result<(), CoordError> {
        let mut w = Writer::new();
        write_item(&mut w, item);
        let b = w.into_inner();
        self.blob
            .try_reserve(b.len())
            .map_err(|_| CoordError::Other("out of memory".into()))?;
        self.blob.extend_from_slice(&b);
        Ok(())
    }

    fn finish(self: Box<Self>) -> RestoreBlob {
        RestoreBlob(self.blob)
    }
}

pub(crate) fn invalid(why: impl Into<std::borrow::Cow<'static, str>>) -> CoordError {
    CoordError::described(
        CoordError::Backend {
            code: Code {
                backend: BackendKind::Znp,
                value: u16::from(Status::INVALID_PARAMETER.0),
                text: None,
            },
            kind: Kind::InvalidParameter,
        },
        why,
    )
}

/// A checked restore: the network, its keys and devices.
#[derive(Clone)]
pub(crate) struct Plan {
    /// Coordinator IEEE (wire order).
    pub(crate) ieee: [u8; 8],
    pub(crate) pan_id: u16,
    pub(crate) ext_pan_id: [u8; 8],
    pub(crate) channel: u8,
    pub(crate) channel_mask: u32,
    pub(crate) nwk_update_id: u8,
    pub(crate) nwk_manager: u16,
    pub(crate) tx_power: Option<i8>,
    pub(crate) network_key: [u8; 16],
    pub(crate) key_seq: u8,
    pub(crate) nwk_counter: u32,
    /// The backup's TC link key counter, when it has one.
    pub(crate) tc_counter: Option<u32>,
    /// The Z-Stack TCLK seed (`stack_specific.zstack.tclk_seed`).
    pub(crate) seed: Option<[u8; 16]>,
    /// The backup has the root key of EmberZNet's hashed link keys.
    pub(crate) ember_root: bool,
    /// Devices with their item index.
    pub(crate) devices: Vec<(u16, BackupDevice)>,
}

impl std::fmt::Debug for Plan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Plan")
            .field("pan_id", &format_args!("0x{:04X}", self.pan_id))
            .field("ext_pan_id", &self.ext_pan_id)
            .field("channel", &self.channel)
            .field("devices", &self.devices.len())
            .finish_non_exhaustive()
    }
}

impl Plan {
    /// The devices' link keys.
    pub(crate) fn keys(&self) -> Vec<([u8; 8], [u8; 16])> {
        self.devices
            .iter()
            .filter_map(|(_, d)| d.link.map(|l| (d.ieee, l.key)))
            .collect()
    }

    /// Whether `d` may have a link key that only EmberZNet makes: from its
    /// root key, which the stick cannot use.
    pub(crate) fn rooted(&self, d: &BackupDevice) -> bool {
        self.ember_root && d.link.is_none() && d.ieee != self.ieee
    }

    /// Decodes and checks a blob of [`BlobEncoder`]: the coordinator, the
    /// network (security level 5, channel 11–26) and its network key are
    /// required.
    pub(crate) fn decode(blob: &[u8]) -> Result<Plan, CoordError> {
        let mut r = Reader::new(blob);
        let (mut node, mut network, mut nkey, mut tc, mut seed) = (None, None, None, None, None);
        let mut ember_root = false;
        let mut devices = Vec::new();
        let mut index: u16 = 0;
        while r.remaining() > 0 {
            match read_item(&mut r).map_err(|e| invalid(format!("restore data: {e}")))? {
                Item::Node(ieee) => node = Some(ieee),
                n @ Item::Network { .. } => network = Some(n),
                Item::NetworkKey(k, s, c) => nkey = Some((k, s, c)),
                Item::TcCounter(c) => tc = Some(c),
                Item::Seed(s) => seed = Some(s),
                Item::Skipped => {}
                Item::EmberRoot => ember_root = true,
                Item::Device(d) => {
                    devices
                        .try_reserve(1)
                        .map_err(|_| CoordError::Other("out of memory".into()))?;
                    devices.push((index, d));
                }
            }
            index = index.saturating_add(1);
        }
        let ieee = node.ok_or_else(|| invalid("the backup names no coordinator"))?;
        let Some(Item::Network {
            pan_id,
            ext_pan_id,
            channel,
            channel_mask,
            nwk_update_id,
            nwk_manager,
            security_level,
            tx_power,
        }) = network
        else {
            return Err(invalid("the backup has no network"));
        };
        let (network_key, key_seq, nwk_counter) =
            nkey.ok_or_else(|| invalid("the backup has no network key (incomplete backup)"))?;
        if security_level != 5 {
            return Err(invalid(format!(
                "security level {security_level} (only 5 is supported)"
            )));
        }
        if !(11..=26).contains(&channel) {
            return Err(invalid(format!("channel {channel} outside 11-26")));
        }
        if network_key == [0; 16] {
            return Err(invalid("all-zero network key"));
        }
        if pan_id == 0xFFFF || pan_id == 0xFFFE {
            return Err(invalid(format!("PAN ID 0x{pan_id:04X}")));
        }
        let mask = channel_mask & 0x07FF_F800;
        Ok(Plan {
            ieee,
            pan_id,
            ext_pan_id,
            channel,
            channel_mask: if mask & (1 << channel) != 0 {
                mask
            } else {
                1 << channel
            },
            nwk_update_id,
            nwk_manager,
            tx_power,
            network_key,
            key_seq,
            nwk_counter,
            tc_counter: tc,
            seed: seed.filter(|s| *s != [0; 16]),
            ember_root,
            devices,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn items() -> Vec<BackupItem> {
        vec![
            BackupItem::Node {
                ieee: [1, 2, 3, 4, 5, 6, 7, 8],
                ieee_override: true,
            },
            BackupItem::Network {
                pan_id: 0x1A62,
                ext_pan_id: [0xDD; 8],
                channel: 15,
                channel_mask: 1 << 15 | 1 << 20,
                nwk_update_id: 3,
                nwk_manager: 0,
                security_level: 5,
                tx_power: Some(-4),
            },
            BackupItem::NetworkKey {
                key: [0x37; 16],
                seq: 1,
                tx_counter: 112_233,
                active: true,
            },
            BackupItem::TcLinkKey {
                key: *b"ZigBeeAlliance09",
                tc_ieee: [1, 2, 3, 4, 5, 6, 7, 8],
                tx_counter: 4096,
                hashed: false,
            },
            BackupItem::ZstackTclkSeed([0x5C; 16]),
            BackupItem::HashedTclkSeed([0x11; 16]),
            BackupItem::Device(BackupDevice {
                ieee: [9; 8],
                nwk: Some(0x4D32),
                is_child: true,
                child: Some(BackupChild {
                    capability: 0x80,
                    timeout_exp: 8,
                }),
                link: Some(BackupLinkKey {
                    key: [0x42; 16],
                    key_seq: 0,
                    attrs: 2,
                    origin: 3,
                    tx_counter: 120,
                    rx_floor: 6,
                }),
            }),
            BackupItem::Device(BackupDevice {
                ieee: [10; 8],
                nwk: None,
                is_child: false,
                child: None,
                link: None,
            }),
        ]
    }

    fn blob(items: &[BackupItem]) -> RestoreBlob {
        let mut e = Box::<BlobEncoder>::default();
        for i in items {
            e.push(i).unwrap();
        }
        e.finish()
    }

    #[test]
    fn a_plan_needs_the_network_and_its_key_and_hides_them_in_debug() {
        let items = items();
        let p = Plan::decode(&blob(&items).0).unwrap();
        assert_eq!(
            (p.pan_id, p.channel, p.nwk_update_id, p.nwk_counter),
            (0x1A62, 15, 3, 112_233)
        );
        assert_eq!(p.seed, Some([0x5C; 16]));
        assert_eq!(p.tc_counter, Some(4096));
        assert_eq!(
            p.devices.iter().map(|(i, _)| *i).collect::<Vec<_>>(),
            [6, 7],
            "item indexes"
        );
        assert_eq!(p.devices[0].1.link.unwrap().tx_counter, 120);
        let dbg = format!("{p:?}");
        assert!(!dbg.contains("55, 55") && !dbg.contains("66, 66"), "{dbg}");
        for skip in [0, 1, 2] {
            let some: Vec<_> = items
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != skip)
                .map(|(_, x)| *x)
                .collect();
            assert!(Plan::decode(&blob(&some).0).is_err(), "without item {skip}");
        }
        assert!(Plan::decode(&[0xEE]).is_err(), "unknown item");
    }
}
