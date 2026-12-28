//! Backup and restore against the simulated NCP: the export of a formed
//! network (keys, frame counters, child and key table), its restore onto
//! another NCP in every verified EZSP version, the frame counter margins,
//! the coordinator IEEE rules (a rewritable token, the one-time token
//! only when confirmed and never twice), refusals that change nothing,
//! and no key in any log line.

use std::sync::Mutex;

use hub_coord::{BackupItem, BackupSink, RestoreEncoder, RestoreOptions, restore_note};

use super::*;

/// Distinct bytes, so that a leak in any formatting is found.
const NKEY: [u8; 16] = [
    0xA7, 0x3C, 0x91, 0x20, 0x5E, 0xD4, 0x0B, 0x76, 0xE8, 0x13, 0xC9, 0x4F, 0x62, 0xB5, 0x08, 0xFA,
];
const ROOT: [u8; 16] = [
    0x1D, 0xE2, 0x57, 0x8C, 0x39, 0xA0, 0xF3, 0x64, 0xCB, 0x0E, 0x95, 0x7A, 0x26, 0xBF, 0x41, 0xD8,
];
const LINK: [u8; 16] = [
    0x6B, 0x92, 0x0D, 0xF5, 0x48, 0xB1, 0x3E, 0xC7, 0x75, 0x2A, 0xE9, 0x10, 0x8F, 0x54, 0xDC, 0x03,
];
const A_IEEE: u64 = 0x000B_57FF_FEAA_0001;
const B_IEEE: u64 = 0x000B_57FF_FEBB_0002;
const CHILD: u64 = 0x0015_8D00_017C_1A5B;
const KEYED: u64 = 0x0017_8801_00AA_BBCC;

static LINES: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct Capture;

impl log::Log for Capture {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }
    fn log(&self, r: &log::Record<'_>) {
        LINES
            .lock()
            .unwrap()
            .push(format!("{} {}", r.target(), r.args()));
    }
    fn flush(&self) {}
}

static CAPTURE: Capture = Capture;

/// Every log line of the test binary from now on.
fn capture_logs() {
    let _ = log::set_logger(&CAPTURE);
    log::set_max_level(log::LevelFilter::Trace);
}

/// Log lines that show any of `keys` (hex either case, decimal or hex
/// lists of its first bytes).
fn leaks(keys: &[[u8; 16]]) -> Vec<String> {
    let lines = LINES.lock().unwrap();
    let mut found = Vec::new();
    for k in keys {
        let lower: String = k.iter().map(|b| format!("{b:02x}")).collect();
        let patterns = [
            lower[..8].to_string(),
            lower[..8].to_uppercase(),
            format!("{:?}", &k[..3])
                .trim_matches(['[', ']'])
                .to_string(),
            format!("{:02X?}", &k[..3])
                .trim_matches(['[', ']'])
                .to_string(),
        ];
        found.extend(
            lines
                .iter()
                .filter(|l| patterns.iter().any(|p| l.contains(p.as_str())))
                .cloned(),
        );
    }
    found
}

#[derive(Default)]
struct Items(Vec<BackupItem>);

impl BackupSink for Items {
    fn item(&mut self, item: &BackupItem) -> Result<(), CoordError> {
        self.0.push(*item);
        Ok(())
    }
}

/// A formed network with a child, a key table entry, frame counters and
/// a NWK update ID.
fn source(version: u8) -> SimConfig {
    let mut c = sim(version);
    c.eui64 = Eui64::from_u64(A_IEEE);
    c.network_key = NKEY;
    c.network_key_sequence = 2;
    c.tc_link_key = ROOT;
    c.nwk_frame_counter = 50_000;
    c.aps_frame_counter = 700;
    c.network.nwk_update_id = 3;
    c.network.channels = (1 << 15) | (1 << 20);
    c.key_table_size = 2;
    c.key_table = vec![
        None,
        Some((
            Eui64::from_u64(KEYED),
            LINK,
            ApsKeyMetadata {
                bitmask: key_bitmask::IS_AUTHORIZED | key_bitmask::HAS_PARTNER_EUI64,
                outgoing_frame_counter: 33,
                incoming_frame_counter: 44,
                ttl_in_seconds: 0,
            },
        )),
    ];
    c.children = vec![ChildData {
        eui64: Eui64::from_u64(CHILD),
        node_type: NodeType::SLEEPY_END_DEVICE,
        id: 0x4D32,
        timeout: 8,
        ..ChildData::default()
    }];
    c
}

/// An NCP without a network, with its own IEEE.
/// An NCP that never ran a network (frame counters 0).
fn target(version: u8) -> SimConfig {
    let mut c = sim(version);
    c.network_formed = false;
    c.nwk_frame_counter = 0;
    c.aps_frame_counter = 0;
    c.eui64 = Eui64::from_u64(B_IEEE);
    c.key_table_size = 4;
    c
}

fn export(rig: &mut Rig, keys: bool) -> Vec<BackupItem> {
    let mut items = Items::default();
    rig.admin.backup_export(keys, &mut items).unwrap();
    items.0
}

fn blob(items: &[BackupItem]) -> hub_coord::RestoreBlob {
    let mut e = Box::<BlobEncoder>::default();
    for i in items {
        e.push(i).unwrap();
    }
    e.finish()
}

fn margins(margin: u32) -> RestoreOptions {
    RestoreOptions {
        nwk_margin: margin,
        aps_margin: margin,
        ..RestoreOptions::default()
    }
}

fn ups(log: &[CoordEvent]) -> usize {
    log.iter().filter(|e| up(e).is_some()).count()
}

fn devices(items: &[BackupItem]) -> Vec<hub_coord::BackupDevice> {
    items
        .iter()
        .filter_map(|i| match i {
            BackupItem::Device(d) => Some(*d),
            _ => None,
        })
        .collect()
}

#[test]
fn a_backup_restores_onto_another_ncp_in_every_verified_version() {
    capture_logs();
    for version in [8, 9, 10, 11, 12, 13, 14, 16, 17, 18, 19] {
        // EZSP 8 has no token interface: the IEEE goes to the one-time
        // custom EUI64 token (confirmed), the NWK update ID stays as
        // `formNetwork` sets it, the child table flags as `setChildData`
        // left them.
        let tokens = version >= 9;
        let mut a = Rig::new(source(version));
        a.next_up();
        let items = export(&mut a, true);
        assert_eq!(
            items[0],
            BackupItem::Node {
                ieee: A_IEEE.to_le_bytes(),
                ieee_override: false
            }
        );
        assert!(
            matches!(items[1], BackupItem::Network { pan_id: 0x1A62, ext_pan_id, channel: 15, channel_mask, nwk_update_id: 3, security_level: 5, .. } if channel_mask == (1 << 15 | 1 << 20) && ext_pan_id == [0xDD; 8]),
            "EZSP {version}: {:?}",
            items[1]
        );
        assert!(items.contains(&BackupItem::NetworkKey {
            key: NKEY,
            seq: 2,
            tx_counter: 50_000,
            active: true
        }));
        // bellows' form: the well-known key, the root as the seed.
        assert!(items.contains(&BackupItem::HashedTclkSeed(ROOT)));
        assert!(items.contains(&BackupItem::TcLinkKey {
            key: ZA09,
            tc_ieee: A_IEEE.to_le_bytes(),
            tx_counter: 700,
            hashed: true
        }));
        let devs = devices(&items);
        assert_eq!(devs.len(), 2, "EZSP {version}: {devs:?}");
        let child = devs.iter().find(|d| d.ieee == CHILD.to_le_bytes()).unwrap();
        assert!(child.is_child && child.nwk == Some(0x4D32) && child.link.is_none());
        assert_eq!(
            child.child.map(|c| (c.capability, c.timeout_exp)),
            Some((0x80, 8))
        );
        let keyed = devs.iter().find(|d| d.ieee == KEYED.to_le_bytes()).unwrap();
        let l = keyed.link.unwrap();
        assert_eq!(
            (l.key, l.attrs, l.origin, l.tx_counter, l.rx_floor),
            (LINK, 2, 3, 33, 44)
        );
        assert!(!keyed.is_child);
        // Without keys: no key, no key table.
        let bare = export(&mut a, false);
        assert!(!bare.iter().any(|i| matches!(
            i,
            BackupItem::NetworkKey { .. }
                | BackupItem::TcLinkKey { .. }
                | BackupItem::HashedTclkSeed(_)
        )));
        assert!(devices(&bare).iter().all(|d| d.link.is_none()));
        a.finish();

        // Onto a blank NCP with the token interface: the IEEE rewritten.
        let mut b = Rig::new(SimConfig {
            token_interface: true,
            ..target(version)
        });
        b.next_up();
        let before = ups(&b.log);
        let blob = blob(&items);
        let o = RestoreOptions {
            ieee_write_once: !tokens,
            ..margins(10_000)
        };
        b.admin.restore_check(&blob, o).unwrap();
        let report = b.admin.backup_restore(blob, o).unwrap();
        // The backup's counters plus the margins (60 000, 10 700), on the
        // NCP's 4096 boundaries (61 440, 12 288); the second reset resumes
        // 4096 above.
        assert_eq!(
            (report.nwk_fc_start, report.aps_fc_start),
            (65_536, 16_384),
            "EZSP {version}: the margins"
        );
        assert_eq!((report.link_keys_on_ncp, report.children), (1, 1));
        let n = b.sim.ncp(|n| n.config().clone());
        assert!(n.network_formed);
        let update_id = if tokens {
            assert_eq!(
                report.notes,
                [(0, restore_note::IEEE_REWRITTEN)],
                "EZSP {version}"
            );
            assert_eq!(n.restored_eui64, Some(Eui64::from_u64(A_IEEE)));
            assert_eq!(n.custom_eui64, None, "the one-time token is untouched");
            3
        } else {
            assert_eq!(
                report.notes,
                [
                    (0, restore_note::IEEE_WRITTEN_ONCE),
                    (0, restore_note::UPDATE_ID_NOT_RESTORED)
                ],
                "EZSP {version}"
            );
            assert_eq!(n.restored_eui64, None);
            assert_eq!(n.custom_eui64, Some(Eui64::from_u64(A_IEEE)));
            0
        };
        assert_eq!(
            (
                n.network.pan_id,
                n.network.extended_pan_id,
                n.network.radio_channel
            ),
            (0x1A62, [0xDD; 8], 15)
        );
        assert_eq!(
            (n.network.channels, n.network.nwk_update_id),
            (1 << 15 | 1 << 20, update_id)
        );
        assert_eq!((n.network_key, n.network_key_sequence), (NKEY, 2));
        assert_eq!((n.tc_link_key, n.tclk_hashed), (ROOT, true));
        assert_eq!((n.nwk_frame_counter, n.aps_frame_counter), (65_536, 16_384));
        assert_eq!(
            n.key_table[0].map(|(e, k, _)| (e, k)),
            Some((Eui64::from_u64(KEYED), LINK))
        );
        assert_eq!(
            n.children
                .iter()
                .map(|c| (c.eui64, c.id))
                .collect::<Vec<_>>(),
            [(Eui64::from_u64(CHILD), 0x4D32)]
        );
        // setChildData left the entry's flags 0x00 (the SDK bug bellows
        // works around): rewritten with 0x80 through the token interface.
        let flags = if tokens { 0x80 } else { 0x00 };
        assert_eq!(n.child_table_flags, [flags], "EZSP {version}");
        let sec = b.sim.ncp(|n| n.security_state()).unwrap();
        assert_eq!(
            sec.bitmask, 0x1B84,
            "no frame counter reset, hashed link keys"
        );
        assert_eq!(
            (sec.preconfigured_key, sec.network_key_sequence_number),
            (ROOT, 2)
        );
        // An NCP reset for the IEEE, another after the child table.
        b.until("the restored network after the last reset", |l| {
            ups(l) >= before + 2
                && l.iter()
                    .rev()
                    .find_map(|e| match e {
                        CoordEvent::Ownership(o) => {
                            Some(matches!(**o, NetworkOwnership::Observed(_)))
                        }
                        _ => None,
                    })
                    .unwrap_or(false)
        });
        match b.coord().status().ownership {
            NetworkOwnership::Observed(id) => {
                assert_eq!(id.ext_pan_id, [0xDD; 8]);
                assert_eq!(id.key_id, Some(NetworkIdentity::key_id_for(&NKEY)));
                assert_eq!(id.coordinator_ieee, A_IEEE.to_le_bytes());
            }
            o => panic!("EZSP {version}: {o:?}"),
        }
        // The restored network exports as the backup, its counters moved
        // on by the margins.
        let again = export(&mut b, true);
        if tokens {
            assert_eq!(again[..2], items[..2], "EZSP {version}");
        } else {
            assert_eq!(again[0], items[0]);
            assert!(matches!(
                again[1],
                BackupItem::Network {
                    nwk_update_id: 0,
                    ..
                }
            ));
        }
        assert!(again.contains(&BackupItem::NetworkKey {
            key: NKEY,
            seq: 2,
            tx_counter: 65_536,
            active: true
        }));
        assert!(again.contains(&BackupItem::HashedTclkSeed(ROOT)));
        b.finish();
    }
    let found = leaks(&[NKEY, ROOT, LINK]);
    assert!(found.is_empty(), "keys in the log: {found:#?}");
}

#[test]
fn the_one_time_ieee_token_is_written_only_when_confirmed_and_only_once() {
    let mut a = Rig::new(source(13));
    a.next_up();
    let items = export(&mut a, true);
    a.finish();
    // The NCP runs another network and has no token interface.
    let mut b = Rig::new(SimConfig {
        network_formed: true,
        network: NetworkParameters {
            extended_pan_id: [0xEE; 8],
            ..SimConfig::default().network
        },
        ..target(13)
    });
    b.next_up();
    let untouched = |b: &Rig, e: &CoordError, what: &str| {
        assert!(
            matches!(
                e.meaning(),
                CoordError::Backend {
                    kind: Kind::InvalidState,
                    ..
                }
            ),
            "{e:?}"
        );
        assert!(e.to_string().contains(what), "{e}");
        let cmds = b.commands();
        assert!(!cmds.contains(&id::LEAVE_NETWORK) && !cmds.contains(&id::SET_MFG_TOKEN));
        assert!(
            b.sim
                .ncp(|n| n.network_up() && n.config().network.extended_pan_id == [0xEE; 8])
        );
    };
    let e = b
        .admin
        .restore_check(&blob(&items), margins(0))
        .unwrap_err();
    untouched(&b, &e, "confirm_ieee_write_once");
    let e = b
        .admin
        .backup_restore(blob(&items), margins(0))
        .unwrap_err();
    untouched(&b, &e, "only once");
    assert_eq!(b.sim.ncp(|n| n.config().custom_eui64), None);

    // Confirmed: written, the network replaced.
    let once = RestoreOptions {
        ieee_write_once: true,
        ..margins(0)
    };
    let r = b.admin.backup_restore(blob(&items), once).unwrap();
    assert!(
        r.notes.contains(&(0, restore_note::IEEE_WRITTEN_ONCE)),
        "{:?}",
        r.notes
    );
    // No token interface: formNetwork's NWK update ID 0 stays.
    assert!(
        r.notes.contains(&(0, restore_note::UPDATE_ID_NOT_RESTORED)),
        "{:?}",
        r.notes
    );
    let n = b.sim.ncp(|n| n.config().clone());
    assert_eq!(n.custom_eui64, Some(Eui64::from_u64(A_IEEE)));
    assert_eq!(n.network.extended_pan_id, [0xDD; 8]);
    assert_eq!(
        b.coord().status().ncp.unwrap().ieee,
        Some(A_IEEE.to_le_bytes())
    );

    // A backup of another coordinator: the token is written already.
    let mut other = items.clone();
    other[0] = BackupItem::Node {
        ieee: 0x0012_4B00_1234_5678u64.to_le_bytes(),
        ieee_override: false,
    };
    let e = b.admin.backup_restore(blob(&other), once).unwrap_err();
    assert!(
        e.to_string().contains("already holds 000B57FFFEAA0001"),
        "{e}"
    );
    assert_eq!(
        b.sim.ncp(|n| n.config().custom_eui64),
        Some(Eui64::from_u64(A_IEEE))
    );
    // Keeping the NCP's IEEE is allowed.
    let keep = RestoreOptions {
        allow_ieee_change: false,
        ..margins(0)
    };
    let r = b.admin.backup_restore(blob(&other), keep).unwrap();
    assert!(r.notes.contains(&(0, restore_note::IEEE_KEPT)));
    assert_eq!(
        b.coord().status().ncp.unwrap().ieee,
        Some(A_IEEE.to_le_bytes())
    );
    b.finish();
}

#[test]
fn exhausted_frame_counters_and_incomplete_backups_change_nothing() {
    let mut a = Rig::new(source(13));
    a.next_up();
    let items = export(&mut a, true);
    let mut late = items.clone();
    for i in &mut late {
        if let BackupItem::NetworkKey { tx_counter, .. } = i {
            *tx_counter = u32::MAX - 100;
        }
    }
    let e = a
        .admin
        .backup_restore(blob(&late), margins(10_000))
        .unwrap_err();
    assert!(e.to_string().contains("frame counter"), "{e}");
    let bare = export(&mut a, false);
    let e = a.admin.backup_restore(blob(&bare), margins(0)).unwrap_err();
    assert!(e.to_string().contains("no network key"), "{e}");
    assert!(!a.commands().contains(&id::LEAVE_NETWORK));
    assert!(a.sim.ncp(|n| n.network_up()));
    a.finish();
}

/// A restore never starts below the NCP's own frame counters: an older
/// backup of the network it runs (restored directly, or after the leave
/// hub-app does first), another network's higher counters, a stored
/// network that is not up.
#[test]
fn a_restore_starts_above_the_ncps_own_frame_counters() {
    let mut a = Rig::new(source(13));
    a.next_up();
    // NWK 50 000, APS 700.
    let items = export(&mut a, true);
    a.finish();
    let restore = |cfg: SimConfig, leave_first: bool| {
        let mut r = Rig::new(cfg);
        r.next_up();
        if leave_first {
            r.admin.leave_reset(false).unwrap();
        }
        let report = r
            .admin
            .backup_restore(blob(&items), margins(10_000))
            .unwrap();
        // What the NCP resumed from after the restore's last reset,
        // above every counter it held before.
        let n = r.sim.ncp(|n| n.config().clone());
        assert_eq!(
            (n.nwk_frame_counter, n.aps_frame_counter),
            (report.nwk_fc_start, report.aps_fc_start)
        );
        assert!(Some(n.nwk_frame_counter) > r.sim.ncp(|n| n.nwk_counter_high_at_reset()));
        assert_eq!(n.network_key, NKEY);
        r.finish();
        report
    };
    // Days of traffic since the backup.
    let newer = SimConfig {
        nwk_frame_counter: 120_000,
        aps_frame_counter: 5_000,
        ..source(13)
    };
    for leave_first in [false, true] {
        let r = restore(newer.clone(), leave_first);
        assert_eq!(
            (r.nwk_fc_start, r.aps_fc_start),
            (135_168, 20_480),
            "leave first: {leave_first}"
        );
        assert!(r.notes.contains(&(0, restore_note::FLOOR_RAISED)));
    }
    let other = SimConfig {
        network_key: LINK,
        nwk_frame_counter: 900_000,
        ..source(13)
    };
    let r = restore(other, false);
    assert_eq!((r.nwk_fc_start, r.aps_fc_start), (917_504, 16_384));
    // networkInit failed: the network is stored, not up.
    let down = SimConfig {
        network_init_fails: true,
        ..newer.clone()
    };
    let mut d = Rig::new(down);
    d.next_up();
    assert_eq!(d.coord().status().network_state, NetState::FormedDown);
    d.sim.ncp(|n| n.config_mut().network_init_fails = false);
    let r = d
        .admin
        .backup_restore(blob(&items), margins(10_000))
        .unwrap();
    assert_eq!((r.nwk_fc_start, r.aps_fc_start), (135_168, 20_480));
    d.finish();
    // Lower own counters: the backup's.
    let r = restore(source(13), false);
    assert_eq!((r.nwk_fc_start, r.aps_fc_start), (65_536, 16_384));
    assert!(!r.notes.contains(&(0, restore_note::FLOOR_RAISED)));
}

/// The hub restarted between the leave and the restore: the worker no
/// longer holds the left network's counters, the NCP stores no network but
/// still reports them (its tokens): the restore starts above them, and
/// counters it does not report are no floor (no 2^20 margin either).
#[test]
fn a_restore_after_a_hub_restart_since_the_leave_starts_above_the_ncps_counters() {
    let mut a = Rig::new(source(13));
    a.next_up();
    // NWK 50 000, APS 700.
    let items = export(&mut a, true);
    a.finish();
    let left = |aps_readable: bool| SimConfig {
        network_formed: false,
        nwk_frame_counter: 120_000,
        aps_frame_counter: 5_000,
        aps_frame_counter_readable: aps_readable,
        ..source(13)
    };
    for aps_readable in [true, false] {
        let mut r = Rig::new(left(aps_readable));
        r.next_up();
        assert_eq!(r.coord().status().network_state, NetState::None);
        let report = r
            .admin
            .backup_restore(blob(&items), margins(10_000))
            .unwrap();
        let aps = if aps_readable { 20_480 } else { 12_288 };
        assert_eq!(
            (report.nwk_fc_start, report.aps_fc_start),
            (135_168, aps),
            "APS readable: {aps_readable}"
        );
        assert!(report.notes.contains(&(0, restore_note::FLOOR_RAISED)));
        assert!(!report.notes.contains(&(0, restore_note::COUNTERS_UNKNOWN)));
        r.finish();
    }
}

/// EmberZNet keeps the counters `setValue` wrote truncated to 4096 and
/// resumes from there at the next initialization, storing 4096 more for
/// the one after (lab unit, 7.4.5: 96 058 written, 94 208 after the
/// reset). The restore writes boundaries and resets twice: the NCP resumes
/// above every counter it held before the last reset (the restored
/// network's first frames, after `formNetwork`, use the written ones), and
/// the report gives where it resumed, also for an NCP with another step.
#[test]
fn the_restore_resumes_above_the_counters_used_before_its_last_reset() {
    let mut a = Rig::new(SimConfig {
        nwk_frame_counter: 86_058,
        ..source(13)
    });
    a.next_up();
    let items = export(&mut a, true);
    a.finish();
    for (step, nwk, aps) in [(0x1000, 102_400, 16_384), (0x10000, 131_072, 65_536)] {
        let mut b = Rig::new(SimConfig {
            frame_counter_persist_step: step,
            ..target(13)
        });
        b.next_up();
        let keep = RestoreOptions {
            allow_ieee_change: false,
            ..margins(10_000)
        };
        let r = b.admin.backup_restore(blob(&items), keep).unwrap();
        let (n, high) = b
            .sim
            .ncp(|n| (n.config().clone(), n.nwk_counter_high_at_reset()));
        assert_eq!(high, Some(98_304), "step {step}: 96 058 on the boundary");
        assert!(Some(n.nwk_frame_counter) > high, "step {step}");
        assert_eq!(
            (n.nwk_frame_counter, n.aps_frame_counter),
            (nwk, aps),
            "step {step}"
        );
        assert_eq!((r.nwk_fc_start, r.aps_fc_start), (nwk, aps), "step {step}");
        b.finish();
    }
}

/// A stored network whose frame counters the NCP does not report (or
/// reports as 0 while it is not up) gets a margin of 2^20 over the
/// backup's, with a note.
#[test]
fn counters_the_ncp_does_not_report_get_a_large_margin() {
    let mut a = Rig::new(source(13));
    a.next_up();
    let items = export(&mut a, true);
    a.finish();
    let silent = SimConfig {
        nwk_frame_counter_readable: false,
        aps_frame_counter_readable: false,
        ..source(13)
    };
    let not_up = SimConfig {
        network_init_fails: true,
        nwk_frame_counter: 0,
        aps_frame_counter: 0,
        ..source(13)
    };
    // Where the NCP does not report them, the counters written.
    for (cfg, nwk, aps) in [
        (silent, 1_101_824, 1_052_672),
        (not_up, 1_105_920, 1_056_768),
    ] {
        let mut b = Rig::new(cfg);
        b.next_up();
        b.sim.ncp(|n| n.config_mut().network_init_fails = false);
        let r = b
            .admin
            .backup_restore(blob(&items), margins(10_000))
            .unwrap();
        // 50 000 and 700 plus 2^20, on 4096 boundaries; 4096 more after the
        // second reset.
        assert_eq!((r.nwk_fc_start, r.aps_fc_start), (nwk, aps));
        assert!(r.notes.contains(&(0, restore_note::COUNTERS_UNKNOWN)));
        assert!(!r.notes.contains(&(0, restore_note::FLOOR_RAISED)));
        b.finish();
    }
}

#[test]
fn another_stacks_backup_gets_a_new_link_key_root_and_the_large_aps_margin() {
    let mut a = Rig::new(source(13));
    a.next_up();
    // A Z-Stack backup as zigpy-znp writes it: no seed, the devices' own
    // link keys; no TCLK counter (the app passes 2^20 as the margin).
    let items: Vec<BackupItem> = export(&mut a, true)
        .into_iter()
        .filter(|i| {
            !matches!(
                i,
                BackupItem::HashedTclkSeed(_) | BackupItem::TcLinkKey { .. }
            )
        })
        .collect();
    a.finish();
    let mut b = Rig::new(target(13));
    b.next_up();
    let o = RestoreOptions {
        allow_ieee_change: false,
        aps_margin: 1 << 20,
        ..margins(10_000)
    };
    let r = b.admin.backup_restore(blob(&items), o).unwrap();
    assert!(r.notes.contains(&(0, restore_note::TCLK_ROOT_GENERATED)));
    assert!(r.notes.contains(&(0, restore_note::IEEE_KEPT)));
    // Above the device's link key counter (33) plus the margin, on the
    // 4096 boundary, then 4096 more (the second reset).
    assert_eq!(r.aps_fc_start, (1 << 20) + 2 * 4096);
    let n = b.sim.ncp(|n| n.config().clone());
    assert_ne!(n.tc_link_key, ROOT);
    assert_ne!(n.tc_link_key, [0; 16]);
    assert_eq!(n.aps_frame_counter, (1 << 20) + 2 * 4096);
    assert_eq!(
        n.key_table[0].map(|(_, k, _)| k),
        Some(LINK),
        "the device's own key"
    );
    b.finish();
}

#[test]
fn a_tx_power_the_ncp_refuses_forms_at_the_default() {
    let mut a = Rig::new(source(13));
    a.next_up();
    let mut items = export(&mut a, true);
    a.finish();
    for i in &mut items {
        if let BackupItem::Network { tx_power, .. } = i {
            *tx_power = Some(20);
        }
    }
    for version in [13, 19] {
        let mut b = Rig::new(SimConfig {
            max_tx_power: Some(8),
            ..target(version)
        });
        b.next_up();
        let keep = RestoreOptions {
            allow_ieee_change: false,
            ..margins(0)
        };
        b.admin.backup_restore(blob(&items), keep).unwrap();
        let forms = b
            .commands()
            .iter()
            .filter(|c| **c == id::FORM_NETWORK)
            .count();
        assert_eq!(forms, 2, "EZSP {version}: refused at 20 dBm, then 8");
        assert_eq!(b.sim.ncp(|n| n.config().network.radio_tx_power), 8);
        assert!(b.sim.ncp(|n| n.network_up()));
        b.finish();
    }
}

/// A stick moved from another coordinator, held by the network gate (its
/// network stored, not brought up), restored from a backup of another
/// IEEE: the IEEE rewrite's reset must not bring the stick's old network
/// up (its `leaveNetwork` cleared nothing: the network was not up); the
/// restore's form replaces it, and only the restored network comes up.
#[test]
fn a_restore_onto_a_held_stick_never_brings_its_stored_network_up() {
    let mut a = Rig::new(source(13));
    a.next_up();
    let items = export(&mut a, true);
    a.finish();
    let mut stick = SimConfig {
        token_interface: true,
        ..target(13)
    };
    stick.network_formed = true;
    stick.network.extended_pan_id = [0x0F; 8];
    stick.network.pan_id = 0x0F0F;
    let gate = OwnerGate::owner([0xEE; 8]);
    let mut o = opts();
    o.network_gate = Some(gate.clone());
    let mut b = Rig::with(stick, o, Faults::none(), EVENT_SLOTS);
    b.next_up();
    assert!(!b.commands().contains(&id::NETWORK_INIT), "held");
    let report = b
        .admin
        .backup_restore(blob(&items), margins(10_000))
        .unwrap();
    assert!(report.notes.contains(&(0, restore_note::IEEE_REWRITTEN)));
    let commands = b.commands();
    let form = index_of(&commands, id::FORM_NETWORK);
    assert!(
        commands[..form].iter().all(|c| *c != id::NETWORK_INIT),
        "no networkInit before the restore's form"
    );
    assert!(
        commands[form..].contains(&id::NETWORK_INIT),
        "the restored network comes back"
    );
    assert_eq!(
        *gate.asked.lock().unwrap(),
        [B_IEEE.to_le_bytes()],
        "asked once, before the restore"
    );
    let n = b.sim.ncp(|n| n.config().clone());
    assert_eq!(n.restored_eui64, Some(Eui64::from_u64(A_IEEE)));
    assert_eq!(
        (n.network.extended_pan_id, n.network.pan_id),
        ([0xDD; 8], 0x1A62)
    );
    assert!(b.sim.ncp(|n| n.network_up()));
    let log = b.finish();
    assert!(
        !log.iter().any(|e| matches!(
            e,
            CoordEvent::Ownership(o) if matches!(**o, NetworkOwnership::Observed(n) if n.ext_pan_id == [0x0F; 8])
        )),
        "the stick's old network never reported up"
    );
}

/// A restore checked in one session runs in no other: a restart between
/// the check and the job refuses it before anything changes; the leave
/// reports the session the restore then binds to.
#[test]
fn a_restore_is_bound_to_its_session() {
    let mut a = Rig::new(source(13));
    let old = a.next_up();
    let items = export(&mut a, true);
    a.sim.ncp(|n| n.spontaneous_reset(ResetCode::WATCHDOG));
    let new = a.next_up();
    assert_ne!(old, new);
    let changed = hub_coord::session_changed();
    let seen = hub_coord::Expected::of(&a.coord().status());
    let r = a
        .admin
        .backup_restore_in(old, seen, blob(&items), margins(10_000));
    assert_eq!(r.map(|_| ()), Err(changed));
    assert!(!a.commands().contains(&id::LEAVE_NETWORK));
    assert!(a.sim.ncp(|n| n.network_up()), "nothing was erased");
    // The leave reports the radio it left (same session, no network): the
    // restore that follows must find exactly that.
    let left = a.admin.leave_reset_in(new, false, Some(seen)).unwrap();
    assert_eq!(left.generation, new);
    assert_eq!(left.network.network, None);
    let restored = a
        .admin
        .backup_restore_in(new, left.network, blob(&items), margins(10_000))
        .unwrap();
    // What the restore made, as the backend reports it: the backup's
    // network on this coordinator, up.
    let made = restored.made.expect("the restore reports what it made");
    assert_eq!(made.network.state, NetState::Up);
    assert!(made.is(a.admin.admin_generation(), &a.coord().status()));
    a.finish();
}

/// A restore finds the radio as it was decided on: a network that came up
/// on the blank radio since (a formation by another client) refuses it
/// before anything changes.
#[test]
fn a_restore_refuses_a_radio_that_is_not_the_expected_one() {
    let mut a = Rig::new(source(13));
    let epoch = a.next_up();
    let items = export(&mut a, true);
    let left = a.admin.leave_reset_in(epoch, false, None).unwrap();
    // The blank radio gets a network meanwhile.
    a.admin
        .form_in(left.generation, hub_coord::FormParams::default())
        .unwrap();
    let before = a.commands().len();
    let r = a
        .admin
        .backup_restore_in(left.generation, left.network, blob(&items), margins(10_000));
    assert!(
        r.as_ref().is_err_and(hub_coord::is_network_changed),
        "{r:?}"
    );
    assert!(
        !a.commands()[before..].contains(&id::CLEAR_KEY_TABLE),
        "the restore changed the radio"
    );
    a.finish();
}

/// EmberZNet has one outgoing APS counter for all link keys: a restore
/// starts it above the trust center's and every device's counter in the
/// backup, and never below the minimum starts of a retry.
#[test]
fn the_aps_start_covers_every_link_key_and_the_minimum() {
    let mut a = Rig::new(source(13));
    a.next_up();
    let mut items = export(&mut a, true);
    a.finish();
    for i in &mut items {
        match i {
            BackupItem::TcLinkKey { tx_counter, .. } => *tx_counter = 1_000,
            BackupItem::Device(d) => {
                if let Some(l) = d.link.as_mut() {
                    l.tx_counter = 50_000;
                }
            }
            _ => {}
        }
    }
    assert!(
        devices(&items).iter().any(|d| d.link.is_some()),
        "a device with a link key"
    );
    let mut b = Rig::new(target(13));
    b.next_up();
    let keep = RestoreOptions {
        allow_ieee_change: false,
        ..margins(10_000)
    };
    let s = b
        .admin
        .restore_check_starts(&blob(&items), keep)
        .unwrap()
        .unwrap();
    assert!(
        s.aps >= 60_000,
        "above the device's counter plus the margin: {s:?}"
    );
    let mut o = keep;
    o.min_starts = hub_coord::RestoreStarts {
        nwk: 200_000,
        aps: 300_000,
    };
    let s = b
        .admin
        .restore_check_starts(&blob(&items), o)
        .unwrap()
        .unwrap();
    assert!(
        s.nwk >= 200_000 && s.aps >= 300_000,
        "not below the minimum starts: {s:?}"
    );
    b.finish();
}

/// The key table holds fewer keys than the backup: said before the restore,
/// and the devices are named after it.
#[test]
fn a_small_key_table_names_the_devices_without_a_key() {
    let mut a = Rig::new(source(13));
    a.next_up();
    let mut items = export(&mut a, true);
    a.finish();
    let keyed = devices(&items).into_iter().find(|d| d.link.is_some());
    let keyed = keyed.unwrap();
    let more = [[0xE1; 8], [0xE2; 8]];
    items.extend(more.map(|ieee| BackupItem::Device(hub_coord::BackupDevice { ieee, ..keyed })));
    let mut b = Rig::new(SimConfig {
        key_table_size: 2,
        ..target(13)
    });
    b.next_up();
    let room = b.admin.restore_key_room(&blob(&items)).unwrap().unwrap();
    assert_eq!((room.keys, room.fit, room.update), (3, Some(2), false));
    let keep = RestoreOptions {
        allow_ieee_change: false,
        ..margins(10_000)
    };
    let r = b.admin.backup_restore(blob(&items), keep).unwrap();
    assert_eq!((r.link_keys_on_ncp, r.without_key), (2, vec![more[1]]));
    b.finish();
}

/// A key the NCP makes again from the restored root needs no place in the
/// key table and takes none from the others; only its frame counter counts.
/// Without the root in the file it is a key like any other. The places go to
/// install codes' keys first, to the well-known key last.
#[test]
fn a_key_made_from_the_root_needs_no_place() {
    let mut a = Rig::new(source(13));
    a.next_up();
    let mut items = export(&mut a, true);
    a.finish();
    let keyed = devices(&items).into_iter().find(|d| d.link.is_some());
    let keyed = keyed.unwrap();
    let made = 0x0017_8801_02A1_B2C3u64.to_le_bytes();
    let [wellknown, negotiated, code] = [2u8, 3, 4].map(|i| [0xE0 + i; 8]);
    let hashed = hub_coord::install_code::ember_hashed_key(&ROOT, &made);
    for (ieee, key, origin, tx_counter) in [
        (made, hashed, 3, 90_000),
        (wellknown, *b"ZigBeeAlliance09", 3, 1),
        (negotiated, [0xA1; 16], 2, 1),
        (code, [0xA2; 16], 3, 1),
    ] {
        let link = Some(hub_coord::BackupLinkKey {
            key,
            origin,
            tx_counter,
            ..keyed.link.unwrap()
        });
        items.push(BackupItem::Device(hub_coord::BackupDevice {
            ieee,
            link,
            ..keyed
        }));
    }
    let keep = RestoreOptions {
        allow_ieee_change: false,
        ..margins(10_000)
    };
    for (rooted, keys, table, left) in [
        (true, 4, [keyed.ieee, code], vec![negotiated, wellknown]),
        (
            false,
            5,
            [keyed.ieee, made],
            vec![code, negotiated, wellknown],
        ),
    ] {
        if !rooted {
            items.retain(|i| !matches!(i, BackupItem::HashedTclkSeed(_)));
        }
        let mut b = Rig::new(SimConfig {
            key_table_size: 2,
            ..target(13)
        });
        b.next_up();
        let room = b.admin.restore_key_room(&blob(&items)).unwrap().unwrap();
        assert_eq!((room.keys, room.fit, room.rooted), (keys, Some(2), 0));
        let r = b.admin.backup_restore(blob(&items), keep).unwrap();
        assert_eq!((r.link_keys_on_ncp, r.without_key), (2, left));
        assert!(r.aps_fc_start >= 100_000, "{}", r.aps_fc_start);
        let n = b.sim.ncp(|n| n.config().clone());
        assert_eq!(n.tc_link_key == ROOT, rooted);
        let written: Vec<_> = n.key_table.iter().flatten().map(|(i, ..)| i.0).collect();
        assert_eq!(written, table);
        b.finish();
    }
}
