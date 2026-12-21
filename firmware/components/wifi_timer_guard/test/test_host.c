/* Host test of wifi_timer_guard.c (tools/test_wifi_timer_guard.py builds
 * and runs it): set-up timers are armed by ESP-IDF's functions, others are
 * left unarmed, counted, and logged on the 1st, 2nd, 4th, ... */
#include <stdio.h>
#include <string.h>

#include "host_shim.h"

bool host_in_isr;
bool host_critical;
bool host_cache_enabled = true;
int host_logs;
int host_dram_logs;

static int real_calls;
static ETSTimer *real_timer;
static uint32_t real_time;
static bool real_repeat;
static bool real_us;

void __real_ets_timer_arm(ETSTimer *ptimer, uint32_t time_ms, bool repeat_flag)
{
    real_calls++, real_timer = ptimer, real_time = time_ms, real_repeat = repeat_flag, real_us = false;
}

void __real_ets_timer_arm_us(ETSTimer *ptimer, uint32_t time_us, bool repeat_flag)
{
    real_calls++, real_timer = ptimer, real_time = time_us, real_repeat = repeat_flag, real_us = true;
}

void __wrap_ets_timer_arm(ETSTimer *ptimer, uint32_t time_ms, bool repeat_flag);
void __wrap_ets_timer_arm_us(ETSTimer *ptimer, uint32_t time_us, bool repeat_flag);
uint32_t zrh_wifi_timer_skips(void);

static int failures;
#define CHECK(c) do { if (!(c)) { fprintf(stderr, "%s:%d: %s\n", __FILE__, __LINE__, #c); failures++; } } while (0)

int main(void)
{
    static int handle;
    ETSTimer set_up = {.timer_expire = 0x12121212u, .timer_arg = &handle};
    ETSTimer zeroed;
    memset(&zeroed, 0, sizeof(zeroed));
    /* The magic without its esp_timer: ESP-IDF's arm would abort on the
     * esp_timer_start_* error instead. */
    ETSTimer no_handle = {.timer_expire = 0x12121212u};
    ETSTimer garbage = {.timer_expire = 0xdeadbeefu, .timer_arg = &handle};

    __wrap_ets_timer_arm(&set_up, 250, true);
    CHECK(real_calls == 1 && real_timer == &set_up && real_time == 250 && real_repeat && !real_us);
    __wrap_ets_timer_arm_us(&set_up, 640, false);
    CHECK(real_calls == 2 && real_timer == &set_up && real_time == 640 && !real_repeat && real_us);
    CHECK(zrh_wifi_timer_skips() == 0 && host_logs == 0 && host_dram_logs == 0);

    __wrap_ets_timer_arm(&zeroed, 100, false);
    __wrap_ets_timer_arm_us(&no_handle, 100, false);
    __wrap_ets_timer_arm(&garbage, 100, false);
    __wrap_ets_timer_arm(NULL, 100, false);
    CHECK(real_calls == 2);
    CHECK(zrh_wifi_timer_skips() == 4);
    /* Logged on the 1st, 2nd and 4th. */
    CHECK(host_logs == 3 && host_dram_logs == 0);

    /* From an interrupt, or with the caches off: ROM printing. */
    for (int i = 5; i <= 8; i++) {
        host_in_isr = i == 8;
        __wrap_ets_timer_arm(&zeroed, 100, false);
    }
    host_in_isr = false;
    host_cache_enabled = false;
    for (int i = 9; i <= 16; i++) {
        __wrap_ets_timer_arm(&zeroed, 100, false);
    }
    host_cache_enabled = true;
    CHECK(zrh_wifi_timer_skips() == 16);
    CHECK(host_logs == 3 && host_dram_logs == 2);

    /* In a critical section (interrupts masked, a task): ROM printing too. */
    host_critical = true;
    for (int i = 17; i <= 32; i++) {
        __wrap_ets_timer_arm(&zeroed, 100, false);
    }
    host_critical = false;
    CHECK(zrh_wifi_timer_skips() == 32);
    CHECK(host_logs == 3 && host_dram_logs == 3);

    /* A set-up timer is still armed after skips. */
    __wrap_ets_timer_arm(&set_up, 10, false);
    CHECK(real_calls == 3 && real_timer == &set_up && real_time == 10);

    if (failures == 0) {
        printf("ok\n");
    }
    return failures != 0;
}
