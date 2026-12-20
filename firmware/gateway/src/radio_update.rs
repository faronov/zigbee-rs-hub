//! What the radio flashers have in common (feature `ti-bsl`: the TI ROM
//! bootloader's, [`tiflash`](crate::tiflash); feature `gecko-stream`: the
//! Gecko bootloader's, [`geckoflash`](crate::geckoflash); an image has one
//! of them): the update record in NVS, the hub's restart onto the new
//! firmware, and the network kept before the update put back onto the
//! radio once its session is up (`hub_app::backend::select`).

use std::sync::Mutex;
use std::time::Duration;

use hub_app::backend::select::{self, AfterSwitch};
use hub_devices::hub::ApiError;
use log::warn;
use hub_devices::json;
use serde_json::Value as J;
use zrh_espapp::local::Local;

use crate::{lines, settings};

/// The update record (NVS): the TI radio's key as before the Gecko
/// flasher.
#[cfg(feature = "ti-bsl")]
const STATE_KEY: &str = "ti_update";
#[cfg(not(feature = "ti-bsl"))]
const STATE_KEY: &str = "gecko_update";
const NVS_MAX: usize = 2048;

pub fn api(code: &str, msg: impl Into<String>) -> ApiError {
    ApiError::new(code, msg)
}

/// The update record (NVS).
pub fn state() -> J {
    settings::get_long(STATE_KEY, NVS_MAX).map_or(J::Null, |s| select::stored_json(&s))
}

/// Stores the update record (`null`: removes it).
pub fn save_state(v: &J) {
    let text = v.to_string();
    if let Err(e) = settings::set(STATE_KEY, if v.is_null() { None } else { Some(&text) }) {
        warn!("radio: {STATE_KEY} not stored: {e}");
    }
}

/// An API session of the hub's own.
pub fn local() -> Result<Local, String> {
    Local::open(crate::hub::APP.get().ok_or("the hub is not running")?)
}

/// Restarts the hub (the app saves its registry first).
pub fn restart_hub() {
    restart_hub_with(local().ok())
}

pub fn restart_hub_with(session: Option<Local>) {
    if let Some(mut l) = session {
        match l.call("hub/reboot", json!({}), Duration::from_secs(5)) {
            Ok(_) => {
                std::thread::sleep(Duration::from_secs(8));
                warn!("radio: hub/reboot did not restart the hub");
            }
            Err(e) => warn!("radio: hub/reboot: {e}"),
        }
    }
    crate::restart()
}

// ---- after the restart: the kept network onto the radio ----

static RESTORING: Mutex<bool> = Mutex::new(false);

/// Why the NCP watchdog leaves the radio alone now (besides the
/// flasher's own hold): the kept network goes onto the new firmware.
pub fn hold() -> Option<&'static str> {
    if *RESTORING.lock().unwrap() { Some("restore") } else { None }
}

/// At boot: an update cut short is reported (`loader`: the bootloader it
/// left the radio in); a kept network the update asked to restore goes
/// onto the radio once its session is up.
pub fn after_start(loader: &str) {
    let mut st = state();
    if select::update_interrupted(&mut st) {
        st["in_bootloader"] = true.into();
        st["message"] = format!(
            "the hub restarted during the radio's update (a power cut or a reset): the radio waits in its {loader}; upload the \
             image again"
        )
        .into();
        save_state(&st);
        warn!("radio: the last update was interrupted");
    }
    if st["restore"] == "pending" {
        spawn_restore();
    }
}

pub fn spawn_restore() -> bool {
    {
        let mut r = RESTORING.lock().unwrap();
        if *r {
            return false;
        }
        *r = true;
    }
    let spawned = hub_coord::thread::spawn("radio-restore", 10 * 1024, || {
        let r = restore_kept();
        let mut st = state();
        match &r {
            Ok(m) => {
                warn!("radio: {m}");
                st["restore"] = "done".into();
                st["restore_message"] = m.clone().into();
            }
            Err(m) => {
                warn!("radio: the kept network was not restored: {m}");
                st["restore"] = "failed".into();
                st["restore_message"] = m.clone().into();
            }
        }
        if st["phase"] == "flashed" {
            st["phase"] = "done".into();
        }
        save_state(&st);
        *RESTORING.lock().unwrap() = false;
    });
    if spawned.is_err() {
        *RESTORING.lock().unwrap() = false;
    }
    spawned.is_ok()
}

fn restore_kept() -> Result<String, String> {
    let epid = state()["backup_epid"].as_str().ok_or("no network was kept before the update")?.to_string();
    let app = crate::hub::APP.get().cloned().ok_or("the hub is not running")?;
    if !app.wait(Duration::from_secs(120), |s| s.session_up) {
        return Err("the radio's session did not come up within 2 minutes".into());
    }
    std::thread::sleep(Duration::from_secs(3));
    let mut l = local()?;
    let info = l.call("network/info", json!({}), Duration::from_secs(10))?;
    let mut kept = l.call("network/backup/replaced", json!({"ext_pan_id": epid}), Duration::from_secs(30))?;
    let backup = kept["backup"].take();
    match select::after_switch(&info, &backup) {
        AfterSwitch::Done => Ok("the radio runs the kept network already".into()),
        AfterSwitch::Refuse(why) => Err(why),
        AfterSwitch::Restore => {
            warn!("radio: restoring network {epid} onto the new firmware");
            let r = l.call("network/restore", json!({"backup": backup, "confirm": true}), Duration::from_secs(240))?;
            Ok(format!(
                "network {epid} restored onto the radio: PAN 0x{:04X}, channel {}, {} devices, NWK frame counter from {}",
                r["pan_id"].as_u64().unwrap_or(0),
                r["channel"],
                r["devices"],
                r["nwk_fc_start"]
            ))
        }
    }
}

/// `ncp/update/restore` (`flashing`: the flasher's job runs).
pub fn restore_request(flashing: bool) -> Result<(), ApiError> {
    let st = state();
    if st["backup_epid"].as_str().is_none() {
        return Err(api("not_found", "no network was kept before a radio update"));
    }
    if flashing {
        return Err(api("busy", "the radio is being flashed"));
    }
    if !select::restore_offered(&st) {
        return Err(api("invalid_state", format!("the kept network's restore is {}", st["restore"].as_str().unwrap_or("?"))));
    }
    if spawn_restore() { Ok(()) } else { Err(api("busy", "a restore is running")) }
}

/// `ncp/update/reset` (`flashing`: the flasher's job runs).
pub fn reset_request(flashing: bool) -> Result<(), ApiError> {
    if flashing {
        return Err(api("busy", "the radio is being flashed"));
    }
    lines::reset_to_app();
    hub_coord::thread::spawn("hub-restart", 8192, restart_hub).map(drop).map_err(|e| api("failed", format!("thread: {e}")))
}
