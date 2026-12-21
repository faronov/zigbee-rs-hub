//! The Wi-Fi driver's legacy timers, guarded
//! (`firmware/components/wifi_timer_guard`, linked by every image with
//! Wi-Fi): an arm of a timer that ESP-IDF's `ets_timer_setfn` has not set up
//! is skipped and counted instead of ESP-IDF's assert, which restarted the
//! hub.

unsafe extern "C" {
    fn zrh_wifi_timer_skips() -> u32;
}

/// Arms of a timer not set up the Wi-Fi driver asked for since boot, and
/// that were skipped (`hub/system` `wifi.timer_skips`).
pub fn timer_skips() -> u32 {
    // SAFETY: reads the component's counter.
    unsafe { zrh_wifi_timer_skips() }
}
