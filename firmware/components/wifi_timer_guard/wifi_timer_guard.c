/*
 * The Wi-Fi driver's legacy timers, guarded (docs/crash-reports.md, "The Wi-Fi
 * driver's timer assert").
 *
 * The closed Wi-Fi libraries arm their ETSTimers through ESP-IDF's
 * adapters (esp_wifi's timer_arm_wrapper, esp_coex's
 * esp_coex_common_timer_arm_us_wrapper), which call ets_timer_arm and
 * ets_timer_arm_us. Those assert that the timer was set up by
 * ets_timer_setfn (components/esp_timer/src/ets_timer_legacy.c): a station
 * that armed one that was not (ESP-IDF v5.5.6, ESP32-S3, sta_recv_mgmt after
 * 23 h up) restarted the hub. The linker sends both calls here (--wrap,
 * CMakeLists.txt): a timer that is set up is armed by ESP-IDF's own
 * function; one that is not is left unarmed, counted and logged instead of
 * the assert.
 *
 * Not armed rather than set up here: ESP-IDF keeps the timer's callback in
 * the esp_timer that ets_timer_setfn creates, whose handle is the timer's
 * timer_arg; timer_func is never written. A timer that is not set up (zeroed
 * by the driver, or never set up) has no callback to set it up with.
 *
 * In IRAM as the functions it wraps: the driver may arm a timer from its
 * interrupt, in a critical section or with the flash caches off. Then only
 * ROM printing is safe; otherwise the warning goes through ESP-IDF's log
 * (the hub's kept log).
 *
 * The network thread reconnects the station after a skip
 * (zrh_wifi_timer_skips): the timer the driver did not get may be the one
 * that notices a lost access point. Never from here (the driver's task).
 */

#ifdef WIFI_TIMER_GUARD_HOST_TEST
#include "host_shim.h"
#else
#include <inttypes.h>
#include <stdbool.h>
#include <stdint.h>

#include "esp_attr.h"
#include "esp_log.h"
#include "esp_private/cache_utils.h"
#include "freertos/FreeRTOS.h"
#include "rom/ets_sys.h"
#include "sdkconfig.h"
#endif

/* In IRAM where the functions they wrap are (ESP_TIMER_IRAM_ATTR, esp_timer's
 * private esp_timer_impl.h). */
#if CONFIG_ESP_TIMER_IN_IRAM
#define GUARD_IRAM_ATTR IRAM_ATTR
#else
#define GUARD_IRAM_ATTR
#endif

/* ets_timer_legacy.c: a set-up timer's timer_expire holds this. */
#define TIMER_INITIALIZED_VAL 0x12121212u

void __real_ets_timer_arm(ETSTimer *ptimer, uint32_t time_ms, bool repeat_flag);
void __real_ets_timer_arm_us(ETSTimer *ptimer, uint32_t time_us, bool repeat_flag);

/* Arms skipped since boot. Increments from both cores could race and lose
 * one: a count of rare events, not worth a lock in the driver's path. */
static volatile uint32_t s_skipped;

static const char TAG[] = "wifi_timer_guard";

static GUARD_IRAM_ATTR bool armable(ETSTimer *ptimer, uint32_t time, bool us)
{
    if (ptimer != NULL && ptimer->timer_expire == TIMER_INITIALIZED_VAL && ptimer->timer_arg != NULL) {
        return true;
    }
    uint32_t n = s_skipped + 1;
    s_skipped = n;
    /* The 1st, 2nd, 4th, 8th, ...: a burst cannot flood the log. ESP-IDF's
     * log takes locks (newlib's stdout among them): only from a task that
     * may block, outside a critical section (xPortCanYield) and with the
     * flash caches on; else ROM printing. */
    if ((n & (n - 1)) == 0) {
        if (xPortInIsrContext() || !xPortCanYield() || !spi_flash_cache_enabled()) {
            ESP_DRAM_LOGW(DRAM_STR("wifi_timer_guard"), "Wi-Fi driver armed a timer not set up (%p, %" PRIu32 " %s): not armed (%" PRIu32 " since boot)",
                          ptimer, time, us ? DRAM_STR("us") : DRAM_STR("ms"), n);
        } else {
            ESP_LOGW(TAG, "Wi-Fi driver armed a timer not set up (%p, %" PRIu32 " %s): not armed (%" PRIu32 " since boot)",
                     ptimer, time, us ? "us" : "ms", n);
        }
    }
    return false;
}

void GUARD_IRAM_ATTR __wrap_ets_timer_arm(ETSTimer *ptimer, uint32_t time_ms, bool repeat_flag)
{
    if (armable(ptimer, time_ms, false)) {
        __real_ets_timer_arm(ptimer, time_ms, repeat_flag);
    }
}

void GUARD_IRAM_ATTR __wrap_ets_timer_arm_us(ETSTimer *ptimer, uint32_t time_us, bool repeat_flag)
{
    if (armable(ptimer, time_us, true)) {
        __real_ets_timer_arm_us(ptimer, time_us, repeat_flag);
    }
}

/* For `hub/system` `wifi.timer_skips` (zrh-espapp's wifi_timer_guard). */
uint32_t zrh_wifi_timer_skips(void)
{
    return s_skipped;
}
