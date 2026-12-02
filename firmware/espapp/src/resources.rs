//! The [`Resources`] of this boot: buffer limits from the PSRAM detected
//! (`hub_core::resources`); the lite edition's images (feature `lite`)
//! have their own, `Resources::LITE` (`Resources::LITE_ZNP` with
//! `lite-znp`).

use std::sync::OnceLock;

use esp_idf_svc::sys;
use hub_core::resources::Resources;

/// This boot's limits.
pub fn get() -> &'static Resources {
    static RESOURCES: OnceLock<Resources> = OnceLock::new();
    RESOURCES.get_or_init(|| {
        let psram = unsafe { sys::heap_caps_get_total_size(sys::MALLOC_CAP_SPIRAM) };
        match (cfg!(feature = "lite") && psram == 0, cfg!(feature = "lite-znp")) {
            (true, false) => Resources::LITE,
            (true, true) => Resources::LITE_ZNP,
            (false, _) => Resources::for_psram(psram),
        }
    })
}

/// Whether the app starts: with PSRAM, or in an image built without PSRAM
/// support (the no-PSRAM profile). An image built for PSRAM that finds none
/// does not start it (the other image is the remedy).
pub fn app_allowed() -> bool {
    !get().internal_fallback() || cfg!(not(esp_idf_spiram))
}
