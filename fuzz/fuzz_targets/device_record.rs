//! The hub's own records in its store, read back at start (local input:
//! the flash, or a corrupted or downgraded store): a device snapshot
//! (`hub-app` `registry`: compact, or the JSON of a release before 0.5.0)
//! restored into the engine with its kept last values (`hub-devices`), the
//! reporting defaults, the OTA server's settings and per-device state
//! (`hub-ota`), the coordinator's owner tag and watchdog memory
//! (`hub-coord`); a compact device record (`hub_devices::record`, format
//! 1), whose encoding of what it decodes decodes and encodes the same. The
//! first byte picks the record. Nothing may panic.
#![no_main]

use hub_fuzz::engine::Engine;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((&sel, rest)) = data.split_first() else {
        return;
    };
    match sel % 6 {
        0 => {
            let Ok(s) = hub_app::registry::decode(rest) else {
                return;
            };
            let id = s.id.clone();
            let mut e = Engine::empty();
            if e.hub.restore_device(s, None, e.now).is_ok() {
                let _ = e.hub.snapshot_device(&id).map(|s| s.to_bytes());
                let now = e.now + 60_000;
                e.hub.tick(now);
            }
        }
        1 => {
            // A snapshot of a device that resolved, then its last values as
            // stored (compact, or the JSON of a release before 0.5.0).
            let Ok(v) = hub_app::laststate::decode(rest) else {
                return;
            };
            let mut e = Engine::new();
            for id in [
                "zb:00158d0000000002",
                "zb:00158d0000000003",
                "zb:00158d0000000004",
            ] {
                let _ = e.hub.restore_last_values(id, &v, e.now);
            }
        }
        2 => {
            let mut e = Engine::empty();
            let _ = e.hub.load_reporting_defaults(rest);
            let _ = hub_devices::reporting::ReportDefaults::from_bytes(rest);
        }
        3 => {
            let _ = hub_ota::server::Settings::from_bytes(rest).to_bytes();
            let _ = hub_ota::server::DevState::from_bytes(rest, 1_795_230_000_000)
                .map(|d| d.to_bytes());
        }
        5 => {
            let Ok(s) = hub_devices::record::decode(rest) else {
                return;
            };
            let once = hub_devices::record::encode(&s);
            let again = hub_devices::record::decode(&once).expect("an encoded record decodes");
            assert_eq!(
                hub_devices::record::encode(&again),
                once,
                "the record does not round-trip"
            );
            let mut e = Engine::empty();
            let _ = e.hub.restore_device(s, None, e.now);
        }
        _ => {
            let _ = hub_coord::OwnerTag::decode(rest);
            let _ = hub_coord::watchdog::WatchdogMemory::decode(rest);
        }
    }
});
