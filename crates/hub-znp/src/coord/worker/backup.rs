//! Backup export and restore of a Z-Stack 3.x.0 NCP (`docs/znp-backend.md`
//! "Backup and restore"): what zigpy-znp's `load_network_info` reads and
//! its `write_network_info` writes, in the same order.

use hub_coord::{
    BackupChild, BackupDevice, BackupItem, BackupLinkKey, KeyRoom, RestoreOptions, RestoreReport,
    restore_note,
};

use super::*;
use crate::coord::backup::{Plan, invalid};
use crate::security;

/// A device's link key as the NCP keeps it: IEEE, key, outgoing and
/// incoming frame counters, origin (4 hashed and verified, else 3).
type LinkKey = ([u8; 8], [u8; 16], u32, u32, u8);

/// What the restore checks once the restored network runs.
pub(crate) struct Restored {
    plan: Box<Plan>,
    report: RestoreReport,
}

/// The ceiling below which a restored counter plus its margin must stay.
const COUNTER_CEILING: u64 = 1 << 32;

/// The sizes of the NCP's device tables ([`Worker::slots`]).
struct Slots {
    addresses: usize,
    hashed: usize,
    /// Keys no seed gives: one entry in the key data and in the link table.
    unhashed: usize,
    /// Bytes of the APS link key table.
    links_len: usize,
}

/// Where a restored device and its link key go.
enum Place {
    /// No address slot: neither the device nor its key.
    None,
    /// Only counted and named as one without its key ([`Plan::rooted`]): it
    /// has no short address to write, and takes no slot from one that joins.
    Named,
    /// The address only: it has no key, or there is no slot for it.
    Address,
    /// The key as a hashed one, with this seed shift.
    Hashed(u8),
    Unhashed,
}

/// The place of each device of `plan`, in their order.
fn places<'a>(
    plan: &'a Plan,
    seed: &'a [u8; 16],
    slots: &'a Slots,
) -> impl Iterator<Item = Place> + 'a {
    let (mut addresses, mut hashed, mut unhashed) = (0, 0, 0);
    plan.devices.iter().map(move |(_, d)| {
        if plan.rooted(d) && d.nwk.is_none() && !d.is_child {
            return Place::Named;
        }
        if addresses >= slots.addresses {
            return Place::None;
        }
        addresses += 1;
        let Some(l) = d.link else {
            return Place::Address;
        };
        match security::find_shift(&d.ieee, &l.key, seed) {
            Some(shift) if hashed < slots.hashed => {
                hashed += 1;
                Place::Hashed(shift)
            }
            None if unhashed < slots.unhashed => {
                unhashed += 1;
                Place::Unhashed
            }
            _ => Place::Address,
        }
    })
}

impl<T: Transport, C: Clock> Worker<T, C> {
    /// The devices' link keys: hashed TCLK entries under `seed`, unhashed
    /// keys of the APS key data table (through the link key table). The
    /// tables are read an entry at a time: only the devices' entries are
    /// kept.
    fn link_keys(
        &mut self,
        seed: Option<[u8; 16]>,
        devices: &[(u16, AddrMgrEntry)],
    ) -> Result<Vec<LinkKey>, HostError> {
        let mut out = Vec::new();
        if let Some(seed) = seed {
            self.host
                .nv_scan_table(exnv::TCLK_TABLE, TABLE_MAX, |_, v| {
                    let Ok(e) = TclkDevEntry::decode(v) else {
                        return;
                    };
                    if e.ieee == [0; 8] || e.ieee == [0xFF; 8] {
                        return;
                    }
                    if !devices.iter().any(|(_, d)| d.ieee == e.ieee) {
                        return;
                    }
                    let key = security::hashed_key(&e.ieee, &seed, e.seed_shift);
                    // Negotiated only once verified: until then the shift is
                    // an install code's index.
                    let origin = if e.key_attributes == key_attr::VERIFIED {
                        4
                    } else {
                        3
                    };
                    out.push((e.ieee, key, e.tx_counter, e.rx_counter, origin));
                })?;
        }
        let table = match self.host.osal_read(nv::APS_LINK_KEY_TABLE)? {
            Some(t) => decode_link_key_table(&t).unwrap_or_default(),
            None => Vec::new(),
        };
        // The authenticated entries of the devices: (key slot, IEEE).
        let wanted: Vec<(u16, [u8; 8])> = table
            .iter()
            .filter(|e| e.auth_state == AUTHENTICATED_CBCK)
            .filter_map(|e| {
                let (_, d) = devices.iter().find(|(i, _)| *i == e.addr_index)?;
                Some((e.key_nv_id, d.ieee))
            })
            .collect();
        drop(table);
        if !wanted.is_empty() {
            self.host
                .nv_scan_table(exnv::APS_KEY_DATA_TABLE, TABLE_MAX, |i, v| {
                    for (_, ieee) in wanted.iter().filter(|(slot, _)| *slot == i) {
                        let Ok(k) = ApsKeyData::decode(v) else {
                            continue;
                        };
                        if !out.iter().any(|x| x.0 == *ieee) {
                            out.push((*ieee, k.key, k.tx_counter, k.rx_counter, 3));
                        }
                    }
                })?;
        }
        Ok(out)
    }

    /// The backup items of the running network: the coordinator, the
    /// network (NIB), its key and NWK frame counter, the TCLK seed, the
    /// devices of the address manager with their keys (with `keys`). A
    /// network key the build does not let the host read gives a backup
    /// without keys.
    pub(super) fn backup_items(&mut self, keys: bool) -> Result<Vec<BackupItem>, CoordError> {
        if self.net != NetState::Up {
            return Err(Self::not_up());
        }
        self.backup_read(keys).map_err(|e| self.admin_error(e))
    }

    fn backup_read(&mut self, keys: bool) -> Result<Vec<BackupItem>, HostError> {
        let nib = self
            .host
            .osal_read(nv::NIB)?
            .and_then(|b| Nib::decode(&b).ok())
            .ok_or(HostError::Status {
                subsystem: 0x01,
                id: id::SYS_OSAL_NV_READ_EXT,
                status: Status::NV_ITEM_UNINIT,
            })?;
        let mut items = vec![
            BackupItem::Node {
                ieee: self.ieee,
                ieee_override: true,
            },
            BackupItem::Network {
                pan_id: nib.pan_id(),
                ext_pan_id: nib.ext_pan_id(),
                channel: nib.channel(),
                channel_mask: nib.channel_list(),
                nwk_update_id: nib.update_id(),
                nwk_manager: nib.manager_addr(),
                security_level: nib.security_level(),
                tx_power: self.tx_power.or(self.network.and_then(|n| n.tx_power)),
            },
        ];
        let devices = self.address_manager()?;
        let key = if keys {
            match self.host.osal_read(nv::NWK_ACTIVE_KEY_INFO) {
                Ok(Some(k)) => NwkKeyDesc::decode(&k).ok().filter(|k| k.key != [0; 16]),
                Ok(None) | Err(HostError::Status { .. }) => None,
                Err(e) => return Err(e),
            }
        } else {
            None
        };
        let mut links = Vec::new();
        if let Some(k) = key {
            let fc = self.frame_counter_of(nib.ext_pan_id())?.unwrap_or(0);
            items.push(BackupItem::NetworkKey {
                key: k.key,
                seq: k.seq,
                tx_counter: fc,
                active: true,
            });
            let seed = match self.host.osal_read(nv::TCLK_SEED) {
                Ok(Some(s)) => s.get(..16).and_then(|s| s.try_into().ok()),
                Ok(None) | Err(HostError::Status { .. }) => None,
                Err(e) => return Err(e),
            };
            links = self.link_keys(seed, &devices)?;
            // Z-Stack keeps an APS counter per device key: the highest is
            // the trust center's floor.
            let aps = links.iter().map(|l| l.2).max().unwrap_or(0);
            items.push(BackupItem::TcLinkKey {
                key: ZIGBEE_ALLIANCE_09,
                tc_ieee: self.ieee,
                tx_counter: aps,
                hashed: false,
            });
            if let Some(s) = seed {
                items.push(BackupItem::ZstackTclkSeed(s));
            }
        } else if keys {
            info!("znp: the network key is not readable: backup without keys");
        }
        for (_, d) in &devices {
            let child = d.user & addr_mgr_user::ASSOC != 0;
            let capability = if child {
                match self.host.call(&Request::AssocGetWithAddress {
                    ieee: d.ieee,
                    nwk: 0x0000,
                })? {
                    Response::AssocDevice { data } => match AssocDevice::decode(&data) {
                        Ok(a)
                            if a.relation == node_relation::CHILD_FFD
                                || a.relation == node_relation::CHILD_FFD_RX_IDLE =>
                        {
                            0x8E
                        }
                        Ok(a) if a.relation == node_relation::CHILD_RFD_RX_IDLE => 0x8C,
                        _ => 0x80,
                    },
                    _ => 0x80,
                }
            } else {
                0
            };
            let link = links.iter().find(|l| l.0 == d.ieee).map(|l| BackupLinkKey {
                key: l.1,
                key_seq: 0,
                attrs: key_attr::VERIFIED,
                origin: l.4,
                tx_counter: l.2,
                rx_floor: l.3,
            });
            items.push(BackupItem::Device(BackupDevice {
                ieee: d.ieee,
                nwk: (d.nwk < 0xFFF8).then_some(d.nwk),
                is_child: child,
                child: child.then_some(BackupChild {
                    capability,
                    timeout_exp: 8,
                }),
                link,
            }));
        }
        Ok(items)
    }

    /// The counters a restore starts from: the backup's, raised to the
    /// NCP's own (any network it knew, or the one it left: a higher counter
    /// is always safe), plus the margin; refused when that passes 2³².
    pub(super) fn restore_check(
        &mut self,
        plan: &Plan,
        o: RestoreOptions,
    ) -> Result<(u32, bool, u32), CoordError> {
        let floor = match self.frame_counter_floor() {
            Ok(f) => f.max(self.left_fc.unwrap_or(0)),
            Err(e) => return Err(self.admin_error(e)),
        };
        let raised = floor > plan.nwk_counter;
        // Never below the minimum starts (an interrupted attempt's).
        let start = (u64::from(plan.nwk_counter.max(floor)) + u64::from(o.nwk_margin))
            .max(u64::from(o.min_starts.nwk));
        if start >= COUNTER_CEILING {
            return Err(invalid(
                "the network frame counter plus its margin passes 2^32",
            ));
        }
        let aps = plan
            .devices
            .iter()
            .filter_map(|(_, d)| d.link.map(|l| l.tx_counter))
            .chain(plan.tc_counter)
            .max()
            .unwrap_or(0);
        if u64::from(aps) + u64::from(o.aps_margin) >= COUNTER_CEILING {
            return Err(invalid(
                "a link key frame counter plus its margin passes 2^32",
            ));
        }
        Ok((
            start as u32,
            raised,
            (aps + o.aps_margin).max(o.min_starts.aps),
        ))
    }

    /// The restore, first part (zigpy-znp `write_network_info`): the
    /// checks, the NV cleared and the NCP reset, a temporary network formed
    /// (so that every network item exists), another reset, then the
    /// network written into the NV before Z-Stack starts it. The session
    /// ends with the first reset; the second part runs in the next one.
    pub(super) fn restore_start(
        &mut self,
        plan: Box<Plan>,
        o: RestoreOptions,
        expect: Option<hub_coord::Expected>,
        slot: Arc<Slot>,
    ) {
        let at = self.relink();
        let (start, raised, _) = match self.restore_check(&plan, o) {
            Ok(x) => x,
            Err(e) => {
                slot.answer(Answer::Restore(Err(e)));
                return;
            }
        };
        // Every read first (the cleared items' lengths too); then the
        // network the restore was decided on (or the blank one its leave
        // left); then only writes, stopped by a reconnect.
        let lens = match self.clear_nv_lengths() {
            Ok(l) => l,
            Err(e) => return slot.answer(Answer::Restore(Err(host_error(&e)))),
        };
        if let Err(e) = self.expected(expect) {
            slot.answer(Answer::Restore(Err(e)));
            return;
        }
        let link = self.link_seen_now();
        let mut report = RestoreReport {
            nwk_fc_start: start,
            ..RestoreReport::default()
        };
        if raised {
            report.notes.push((0, restore_note::FLOOR_RAISED));
        }
        info!(
            "znp: restoring network {:02X?} (PAN 0x{:04X}, channel {}, {} devices)",
            plan.ext_pan_id,
            plan.pan_id,
            plan.channel,
            plan.devices.len()
        );
        self.end_session();
        match self.restore_write(&plan, o, &mut report, at, (lens, link)) {
            Ok(()) => {
                self.left_fc = None;
                self.pending = Some(Pending::Restore(
                    Box::new(Restored { plan, report }),
                    slot,
                    at,
                ));
            }
            Err(e) => {
                warn!("znp: restore failed: {e}");
                slot.answer(Answer::Restore(Err(host_error(&e))));
            }
        }
        // A new session either way: the NCP was reset.
        self.lost = true;
    }

    /// Resets the NCP and waits until NV can be written (Z-Stack holds in
    /// HOLD until it is started).
    fn raw_reset(&mut self) -> Result<(), HostError> {
        self.host.reset()?;
        Ok(())
    }

    fn restore_write(
        &mut self,
        plan: &Plan,
        o: RestoreOptions,
        report: &mut RestoreReport,
        at: Relink,
        (lens, link): ([(u16, u16); 5], Option<u32>),
    ) -> Result<(), HostError> {
        self.clear_nv_known(lens, link)?;
        self.raw_reset()?;
        self.same_link(at)?;
        // A temporary network with random parameters on the backup's
        // channel: Z-Stack creates the network's NV items when it forms
        // one (zigpy-znp forms on 15, 20 or 25; on a noisy one formation
        // took minutes on a CC2652P stick, HIL).
        let channels = 1u32 << plan.channel;
        let r = self.random16()?;
        let temp: [(u16, Vec<u8>); 5] = [
            (nv::PANID, 0xFFFFu16.to_le_bytes().to_vec()),
            (nv::APS_USE_EXT_PANID, r[..8].to_vec()),
            (nv::PRECFGKEY, self.random16()?.to_vec()),
            (nv::PRECFGKEYS_ENABLE, vec![0]),
            (nv::CHANLIST, channels.to_le_bytes().to_vec()),
        ];
        for (id, v) in &temp {
            self.host.osal_write(*id, v, true)?;
        }
        self.host.call_ok(&Request::BdbSetChannel {
            primary: true,
            channels,
        })?;
        self.host.call_ok(&Request::BdbSetChannel {
            primary: false,
            channels: 0,
        })?;
        self.host.call_ok(&Request::BdbStartCommissioning {
            mode: bdb_mode::NWK_FORMATION,
        })?;
        let started = self.host.wait_for(
            self.opts.formation_timeout,
            |c| matches!(c, Callback::StateChange { state } if *state == dev_state::ZB_COORD),
        )?;
        if started.is_none() {
            return Err(HostError::Timeout {
                subsystem: crate::frame::subsystem::APP_CNF,
                id: id::APP_CNF_BDB_START_COMMISSIONING,
            });
        }
        self.settle_nib()?;
        self.raw_reset()?;
        self.same_link(at)?;
        // The network itself.
        let mut nib = self
            .host
            .osal_read(nv::NIB)?
            .and_then(|b| Nib::decode(&b).ok())
            .ok_or(HostError::Status {
                subsystem: 0x01,
                id: id::SYS_OSAL_NV_READ_EXT,
                status: Status::NV_ITEM_UNINIT,
            })?;
        nib.set_dev_address(0x0000);
        nib.set_pan_id(plan.pan_id);
        nib.set_ext_pan_id(plan.ext_pan_id);
        nib.set_update_id(plan.nwk_update_id);
        nib.set_channel(plan.channel);
        nib.set_channel_list(plan.channel_mask);
        nib.set_security_level(5);
        nib.set_manager_addr(plan.nwk_manager);
        nib.set_coord_address(0x0000);
        let key = NwkKeyDesc {
            seq: plan.key_seq,
            key: plan.network_key,
        };
        let seed = match plan.seed {
            Some(s) => s,
            None => {
                report.notes.push((0, restore_note::TCLK_ROOT_GENERATED));
                self.random16()?
            }
        };
        let seed = security::best_seed(&plan.keys(), seed);
        let mut items: Vec<(u16, Vec<u8>)> = vec![
            (nv::NIB, nib.0.clone()),
            // Else the temporary network's stays in it.
            (nv::PANID, plan.pan_id.to_le_bytes().to_vec()),
            (nv::APS_USE_EXT_PANID, plan.ext_pan_id.to_vec()),
            (nv::EXTENDED_PAN_ID, plan.ext_pan_id.to_vec()),
            (nv::PRECFGKEY, plan.network_key.to_vec()),
            (nv::CHANLIST, plan.channel_mask.to_le_bytes().to_vec()),
            (nv::LOGICAL_TYPE, vec![LOGICAL_TYPE_COORDINATOR]),
            (nv::NWK_ACTIVE_KEY_INFO, key.encode()),
            (nv::NWK_ALTERN_KEY_INFO, key.encode()),
            (nv::TCLK_SEED, seed.to_vec()),
        ];
        if self.ieee != plan.ieee {
            if o.allow_ieee_change {
                // Z-Stack uses `ZCD_NV_EXTADDR` instead of the factory
                // address while it exists: rewritable.
                items.push((nv::EXTADDR, plan.ieee.to_vec()));
                report.notes.push((0, restore_note::IEEE_REWRITTEN));
            } else {
                report.notes.push((0, restore_note::IEEE_KEPT));
            }
        }
        for (id, v) in &items {
            self.host.osal_write(*id, v, true)?;
        }
        let sec = NwkSecMaterial {
            frame_counter: report.nwk_fc_start,
            ext_pan_id: plan.ext_pan_id,
        };
        let empty = NwkSecMaterial {
            frame_counter: 0,
            ext_pan_id: [0; 8],
        };
        if self.host.nv_write_table(
            exnv::NWK_SEC_MATERIAL_TABLE,
            &[sec.encode()],
            &empty.encode(),
            64,
        )? == 0
        {
            return Err(HostError::Status {
                subsystem: 0x01,
                id: id::SYS_NV_WRITE,
                status: Status::NV_ITEM_UNINIT,
            });
        }
        self.write_devices(plan, o, seed, report)?;
        self.host
            .osal_write(nv::ZIGPY_ZNP_MIGRATION_ID, &[nv::ZIGPY_MIGRATION], true)?;
        self.host
            .osal_write(nv::HAS_CONFIGURED_ZSTACK3, &[nv::CONFIGURED], true)?;
        report.aps_fc_start = plan
            .devices
            .iter()
            .filter_map(|(_, d)| d.link.map(|l| l.tx_counter))
            .chain(plan.tc_counter)
            .max()
            .unwrap_or(0)
            .saturating_add(o.aps_margin)
            .max(o.min_starts.aps);
        Ok(())
    }

    /// The sizes of the tables a device's address and link key go into.
    fn slots(&mut self) -> Result<Slots, HostError> {
        let mut size = |table| {
            self.host
                .nv_scan_table(table, TABLE_MAX, |_, _| {})
                .map(usize::from)
        };
        let (addresses, hashed) = (size(exnv::ADDRMGR)?, size(exnv::TCLK_TABLE)?);
        let keys = size(exnv::APS_KEY_DATA_TABLE)?;
        let links_len = self
            .host
            .osal_read(nv::APS_LINK_KEY_TABLE)?
            .map_or(0, |t| t.len());
        Ok(Slots {
            addresses,
            hashed,
            unhashed: keys.min(links_len.saturating_sub(2) / ApsLinkKeyEntry::SIZE),
            links_len,
        })
    }

    /// The device link keys of `plan` and how many of them the NCP keeps.
    /// `None` on a stick that has no tables yet (it never had a network).
    pub(super) fn key_room(&mut self, plan: &Plan) -> Result<Option<KeyRoom>, HostError> {
        let slots = self.slots()?;
        let rooted = plan.devices.iter().filter(|(_, d)| plan.rooted(d)).count();
        let mut room = KeyRoom {
            keys: plan.keys().len() + rooted,
            rooted,
            unnamed: plan.ember_root && !plan.devices.iter().any(|(_, d)| d.ieee != plan.ieee),
            fit: None,
            update: false,
        };
        if slots.addresses == 0 || slots.hashed == 0 || slots.links_len == 0 {
            return Ok(Some(room));
        }
        let seed = security::best_seed(&plan.keys(), plan.seed.unwrap_or_default());
        let placed = places(plan, &seed, &slots);
        let fit = placed.filter(|p| matches!(p, Place::Hashed(_) | Place::Unhashed));
        room.fit = Some(fit.count());
        Ok(Some(room))
    }

    /// The address manager, the hashed TCLK table, the unhashed keys
    /// (APS key data and link key tables), as zigpy-znp's `write_devices`.
    fn write_devices(
        &mut self,
        plan: &Plan,
        o: RestoreOptions,
        seed: [u8; 16],
        report: &mut RestoreReport,
    ) -> Result<(), HostError> {
        let mut addr = Vec::new();
        let mut hashed = Vec::new();
        let mut unhashed = Vec::new();
        let mut links = Vec::new();
        let slots = self.slots()?;
        for ((index, d), place) in plan.devices.iter().zip(places(plan, &seed, &slots)) {
            let unstored = matches!(place, Place::None);
            if d.link.is_some() && matches!(place, Place::None | Place::Address) {
                report.without_key.push(d.ieee);
                report.notes.push((*index, restore_note::IGNORED));
            } else if unstored {
                report.notes.push((*index, restore_note::IGNORED));
            }
            if plan.rooted(d) {
                report.without_key.push(d.ieee);
            }
            if unstored || matches!(place, Place::Named) {
                continue;
            }
            let mut user = addr_mgr_user::DEFAULT;
            if d.is_child {
                user |= addr_mgr_user::ASSOC;
            }
            let at = addr.len() as u16;
            if let Some(l) = d.link {
                let tx = l
                    .tx_counter
                    .saturating_add(o.aps_margin)
                    .max(o.min_starts.aps);
                match place {
                    Place::Hashed(shift) => {
                        user |= addr_mgr_user::SECURITY;
                        hashed.push(
                            TclkDevEntry {
                                tx_counter: tx,
                                rx_counter: l.rx_floor,
                                ieee: d.ieee,
                                key_attributes: key_attr::VERIFIED,
                                key_type: 0,
                                seed_shift: shift,
                            }
                            .encode(),
                        );
                        report.link_keys_on_ncp += 1;
                    }
                    Place::Unhashed => {
                        user |= addr_mgr_user::SECURITY;
                        links.push(ApsLinkKeyEntry {
                            addr_index: at,
                            key_nv_id: unhashed.len() as u16,
                            auth_state: AUTHENTICATED_CBCK,
                        });
                        unhashed.push(
                            ApsKeyData {
                                key: l.key,
                                tx_counter: tx,
                                rx_counter: l.rx_floor,
                            }
                            .encode(),
                        );
                        report.link_keys_on_ncp += 1;
                    }
                    Place::Address | Place::None | Place::Named => {}
                }
            }
            if d.is_child {
                report.children += 1;
            }
            addr.push(
                AddrMgrEntry {
                    user,
                    nwk: d.nwk.unwrap_or(0xFFFE),
                    ieee: d.ieee,
                }
                .encode(),
            );
        }
        self.host.nv_write_table(
            exnv::ADDRMGR,
            &addr,
            &AddrMgrEntry::empty().encode(),
            TABLE_MAX,
        )?;
        if slots.links_len != 0 {
            let table = encode_link_key_table(&links, slots.links_len);
            self.host.osal_write(
                nv::APS_LINK_KEY_TABLE,
                &table[..slots.links_len.max(2)],
                false,
            )?;
        }
        self.host.nv_write_table(
            exnv::TCLK_TABLE,
            &hashed,
            &TclkDevEntry::empty().encode(),
            TABLE_MAX,
        )?;
        let empty_key = ApsKeyData {
            key: [0; 16],
            tx_counter: 0,
            rx_counter: 0,
        };
        self.host.nv_write_table(
            exnv::APS_KEY_DATA_TABLE,
            &unhashed,
            &empty_key.encode(),
            TABLE_MAX,
        )?;
        Ok(())
    }

    /// The restore, second part, in the session after the last reset: the
    /// restored network must run with the backup's extended PAN ID, PAN ID
    /// and key.
    pub(super) fn restore_finish(&mut self, r: Restored) -> Result<RestoreReport, CoordError> {
        let Restored { plan, mut report } = r;
        let Some(n) = self.network.filter(|_| self.net == NetState::Up) else {
            return Err(CoordError::described(
                CoordError::DeliveryUnknown,
                "the restored network did not come up",
            ));
        };
        let key_ok = match &self.ownership {
            NetworkOwnership::Observed(id) => id
                .key_id
                .is_none_or(|k| k == NetworkIdentity::key_id_for(&plan.network_key)),
            _ => false,
        };
        if n.ext_pan_id != plan.ext_pan_id || n.pan_id != plan.pan_id || !key_ok {
            return Err(CoordError::described(
                CoordError::DeliveryUnknown,
                "the NCP runs another network than the restored one",
            ));
        }
        if n.nwk_update_id != plan.nwk_update_id {
            report.notes.push((0, restore_note::UPDATE_ID_NOT_RESTORED));
        }
        if let Ok(Some(fc)) = self.frame_counter_of(plan.ext_pan_id) {
            report.nwk_fc_start = fc;
        }
        if let Some(p) = plan.tx_power.filter(|_| self.tx_power.is_none()) {
            match self.host.call(&Request::SetTxPower { dbm: p }) {
                Ok(Response::TxPower { value: 0 }) => {
                    if let Some(n) = &mut self.network {
                        n.tx_power = Some(p);
                    }
                }
                r => warn!("znp: the backup's TX power {p} dBm: {r:?}"),
            }
        }
        info!(
            "znp: restored network up (NWK frame counter {}, {} link keys)",
            report.nwk_fc_start, report.link_keys_on_ncp
        );
        Ok(report)
    }
}
