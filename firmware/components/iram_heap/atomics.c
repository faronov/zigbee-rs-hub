/* 1-, 2- and 4-byte atomics of Rust data in the classic ESP32's IRAM heap
 * (docs/iram-heap.md; firmware/espapp/src/alloc.rs).
 *
 * Rust is built without S32C1I (`-C target-feature=-s32c1i`), so its atomics
 * call these. ESP-IDF has such functions only with PSRAM, and those take the
 * S32C1I path for every address outside PSRAM. One core runs: masking the
 * interrupts that switch tasks is enough, and the exceptions that emulate
 * byte accesses are taken with interrupts masked too. 8-byte atomics are
 * ESP-IDF's (a critical section, plain loads and stores).
 */
#include <stdbool.h>
#include <stdint.h>
#include "sdkconfig.h"

#if !CONFIG_ESP32_IRAM_AS_8BIT_ACCESSIBLE_MEMORY || !CONFIG_FREERTOS_UNICORE
#error "for the IRAM heap only (firmware/gateway/sdkconfig.iram-heap): masking interrupts is not atomic between two cores"
#endif
#include "xtensa/xtruntime.h"
#include "xtensa/config/core-isa.h"

/* Named on the link line, so that this file is linked. */
const int iram_heap_atomics = 1;

#define ENTER() unsigned s_ = XTOS_SET_INTLEVEL(XCHAL_EXCM_LEVEL)
#define EXIT() XTOS_RESTORE_INTLEVEL(s_)
#define BARRIER() __asm__ volatile("memw" ::: "memory")

#define FETCH(n, type, name, expr) \
    type iram_##name##_##n(volatile type *p, type v, int order) __asm__("__atomic_fetch_" #name "_" #n); \
    type iram_##name##_##n(volatile type *p, type v, int order) \
    { \
        (void)order; \
        ENTER(); \
        type old = *p; \
        *p = (type)(expr); \
        EXIT(); \
        return old; \
    }

#define ATOMICS(n, type) \
    type iram_load_##n(const volatile type *p, int order) __asm__("__atomic_load_" #n); \
    type iram_load_##n(const volatile type *p, int order) \
    { \
        (void)order; \
        type v = *p; \
        BARRIER(); \
        return v; \
    } \
    void iram_store_##n(volatile type *p, type v, int order) __asm__("__atomic_store_" #n); \
    void iram_store_##n(volatile type *p, type v, int order) \
    { \
        (void)order; \
        BARRIER(); \
        *p = v; \
        BARRIER(); \
    } \
    type iram_exchange_##n(volatile type *p, type v, int order) __asm__("__atomic_exchange_" #n); \
    type iram_exchange_##n(volatile type *p, type v, int order) \
    { \
        (void)order; \
        ENTER(); \
        type old = *p; \
        *p = v; \
        EXIT(); \
        return old; \
    } \
    bool iram_cas_##n(volatile type *p, type *expected, type desired, int ok, int fail) \
        __asm__("__atomic_compare_exchange_" #n); \
    bool iram_cas_##n(volatile type *p, type *expected, type desired, int ok, int fail) \
    { \
        (void)ok; \
        (void)fail; \
        ENTER(); \
        type old = *p; \
        bool same = old == *expected; \
        if (same) { \
            *p = desired; \
        } else { \
            *expected = old; \
        } \
        EXIT(); \
        return same; \
    } \
    FETCH(n, type, add, old + v) \
    FETCH(n, type, sub, old - v) \
    FETCH(n, type, and, old & v) \
    FETCH(n, type, or, old | v) \
    FETCH(n, type, xor, old ^ v) \
    FETCH(n, type, nand, ~(old & v))

ATOMICS(1, uint8_t)
ATOMICS(2, uint16_t)
ATOMICS(4, uint32_t)

