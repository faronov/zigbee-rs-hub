/* What wifi_timer_guard.c takes from ESP-IDF, for its host test
 * (tools/test_wifi_timer_guard.py). */
#pragma once

#include <inttypes.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#define IRAM_ATTR
#define DRAM_STR(s) (s)

typedef void ETSTimerFunc(void *timer_arg);

typedef struct _ETSTIMER_ {
    struct _ETSTIMER_ *timer_next;
    uint32_t timer_expire;
    uint32_t timer_period;
    ETSTimerFunc *timer_func;
    void *timer_arg;
} ETSTimer;

extern bool host_in_isr;
extern bool host_critical;
extern bool host_cache_enabled;
extern int host_logs;
extern int host_dram_logs;

static inline bool xPortInIsrContext(void) { return host_in_isr; }
static inline bool xPortCanYield(void) { return !host_in_isr && !host_critical; }
static inline bool spi_flash_cache_enabled(void) { return host_cache_enabled; }

#define ESP_LOGW(tag, ...) ((void)(tag), host_logs++)
#define ESP_DRAM_LOGW(tag, ...) ((void)(tag), host_dram_logs++)
