//! The `Resources` of this boot (`zrh_espapp::resources`) and what the
//! image was built with.

pub use zrh_espapp::resources::{app_allowed, get};

/// The ZRHP host core's thread stacks of this boot's profile.
#[cfg(feature = "zrhp")]
pub fn zrhp_stacks(hc: &mut hub_ncp::lifecycle::HubConfig) {
    let r = get();
    if let Some(stack) = r.zrhp_driver_stack {
        hc.driver.stack_size = stack;
    }
    if let Some(stack) = r.zrhp_lifecycle_stack {
        hc.lifecycle_stack = stack;
    }
    if let Some(stack) = r.zrhp_pump_stack {
        hc.pump_stack = stack;
    }
}

/// Cargo features, PSRAM interface and core dump writer of the image, also
/// as a marker in the binary that tools/release-images.py checks against the
/// board entry (`coredump=flash` only for a table with a `coredump`
/// partition: the 8 MB images; the 4 MB ones are built with
/// firmware/hub/sdkconfig.4mb). The updater looks for `;psram=…;` only.
macro_rules! build {
    ($psram:literal, $coredump:literal) => {
        concat!("tbr-hub-build:features=", env!("TBR_HUB_FEATURES"), ";psram=", $psram, ";coredump=", $coredump, ";")
    };
}
#[cfg(all(esp_idf_spiram_mode_oct, esp_idf_esp_coredump_enable_to_flash))]
pub const BUILD: &str = build!("octal", "flash");
#[cfg(all(esp_idf_spiram_mode_oct, not(esp_idf_esp_coredump_enable_to_flash)))]
pub const BUILD: &str = build!("octal", "none");
#[cfg(all(not(esp_idf_spiram_mode_oct), esp_idf_esp_coredump_enable_to_flash))]
pub const BUILD: &str = build!("quad", "flash");
#[cfg(all(not(esp_idf_spiram_mode_oct), not(esp_idf_esp_coredump_enable_to_flash)))]
pub const BUILD: &str = build!("quad", "none");

fn build_field(key: &str) -> &'static str {
    BUILD
        .split(';')
        .find_map(|f| f.rsplit(':').next().and_then(|f| f.strip_prefix(key)).and_then(|v| v.strip_prefix('=')))
        .unwrap_or("")
}

/// Cargo features of the image (`mqtt,advanced`).
pub fn features() -> &'static str {
    build_field("features")
}

/// PSRAM interface the image was built for (`quad`/`octal`).
pub fn psram_mode() -> &'static str {
    build_field("psram")
}

/// The release manifest's board id of this image on `layout`
/// (tools/release-images.py `BOARDS`). It is the image's update channel:
/// the update check and Home Assistant look it up, so zrh-pr2-matter (its
/// own id) and zrh-pr2 are never offered each other.
#[cfg(feature = "app")]
pub fn board_id(layout: hub_core::layout::Layout) -> Option<&'static str> {
    use hub_core::layout::Layout;
    let dev = cfg!(feature = "dev");
    let octal = psram_mode() == "octal";
    if cfg!(feature = "board-pr2") {
        let id = if cfg!(feature = "matter-bridge") { "sonoff-zbbridge-pr2-matter" } else { "sonoff-zbbridge-pr2" };
        return (layout == Layout::Safeboot16 && !dev && octal).then_some(id);
    }
    Some(match (layout, dev, octal) {
        (Layout::Safeboot8, false, false) => "thread-br-s3-hub-8mb",
        (Layout::Safeboot8, false, true) => "thread-br-s3-hub-8mb-opi",
        (Layout::Safeboot8, true, false) => "thread-br-s3-hub-8mb-devtools",
        (Layout::Safeboot8, true, true) => "thread-br-s3-hub-8mb-devtools-opi",
        (Layout::Safeboot4, false, false) => "thread-br-s3-hub-4mb",
        (Layout::Safeboot4, false, true) => "thread-br-s3-hub-4mb-opi",
        _ => return None,
    })
}

/// The other PSRAM interface's image, for the wrong-image message.
pub fn other_psram_mode() -> &'static str {
    if psram_mode() == "octal" { "quad" } else { "octal" }
}

/// The wrong-image message (console, log, web page).
pub fn wrong_image() -> String {
    format!(
        "PSRAM not detected: this image is for {} PSRAM. The Zigbee network keeps running, but the hub application \
         (web UI, Home Assistant API, MQTT) is not started. Flash the {} PSRAM image (the web flasher picks it by the chip).",
        psram_mode(),
        other_psram_mode(),
    )
}

pub fn log() {
    let r = get();
    if r.internal_fallback() {
        log::warn!("{}", wrong_image());
    } else {
        log::info!(
            "{} KiB PSRAM ({}): {} HTTP sockets, {} KiB queued per WebSocket client",
            r.psram_bytes / 1024,
            psram_mode(),
            r.http_sockets,
            r.ws_client_bytes / 1024,
        );
    }
}
