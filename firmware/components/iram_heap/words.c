/* memcmp and memmove by aligned words: the C library's (in ROM) work byte by
 * byte, and in IRAM every byte loaded or stored is an emulated access (170 to
 * 200 cycles). memmove alone was four fifths of them with 33 devices. Only aligned
 * words that hold bytes of the block are read.
 */
#include <stddef.h>
#include <stdint.h>
#ifdef IRAM_HEAP_HOST_TEST
#include "host_shim.h"
#else
#include "xtensa/xtruntime.h"
#include "xtensa/config/core-isa.h"
void *copy_up(void *d, const void *s, size_t n) __asm__("memcpy");
#endif

static inline uint32_t word(const uint8_t *p)
{
    return *(const volatile uint32_t *)((uintptr_t)p & ~(uintptr_t)3);
}

static inline uint32_t byte(const uint8_t *p)
{
    return word(p) >> (((uintptr_t)p & 3) * 8) & 0xFF;
}

int __wrap_memcmp(const void *va, const void *vb, size_t n)
{
    const uint8_t *a = va, *b = vb;
    for (; n && ((uintptr_t)a & 3); a++, b++, n--) {
        int d = (int)byte(a) - (int)byte(b);
        if (d) {
            return d;
        }
    }
    unsigned sh = ((uintptr_t)b & 3) * 8;
    if (n >= 4) {
        uint32_t lo = word(b);
        for (; n >= 4; a += 4, b += 4, n -= 4) {
            uint32_t w;
            if (sh) {
                uint32_t hi = word(b + 4);
                w = lo >> sh | hi << (32 - sh);
                lo = hi;
            } else {
                w = word(b);
            }
            uint32_t v = word(a), x = v ^ w;
            if (x) {
                unsigned at = (unsigned)__builtin_ctz(x) & ~7u;
                return (int)(v >> at & 0xFF) - (int)(w >> at & 0xFF);
            }
        }
    }
    for (; n; a++, b++, n--) {
        int d = (int)byte(a) - (int)byte(b);
        if (d) {
            return d;
        }
    }
    return 0;
}

/* A byte stored through its word, as the exception handler does: nobody
 * else's bytes in it change meanwhile. */
static inline void put(uint8_t *p, uint32_t v)
{
    volatile uint32_t *w = (volatile uint32_t *)((uintptr_t)p & ~(uintptr_t)3);
    unsigned sh = ((uintptr_t)p & 3) * 8, level = XTOS_SET_INTLEVEL(XCHAL_EXCM_LEVEL);
    *w = (*w & ~(0xFFu << sh)) | v << sh;
    XTOS_RESTORE_INTLEVEL(level);
}

void *__wrap_memmove(void *vd, const void *vs, size_t n)
{
    uint8_t *d = vd;
    const uint8_t *s = vs;
    /* The ROM's memcpy copies upwards by words, reading ahead of what it
     * writes: right unless the block moves up into itself. */
    if ((uintptr_t)d - (uintptr_t)s >= n) {
        return copy_up(vd, vs, n);
    }
    d += n;
    s += n;
    for (; n && ((uintptr_t)d & 3); n--) {
        put(--d, byte(--s));
    }
    unsigned sh = ((uintptr_t)s & 3) * 8;
    if (sh && n >= 4) {
        uint32_t hi = word(s);
        for (; n >= 4; n -= 4) {
            d -= 4;
            s -= 4;
            uint32_t lo = word(s);
            *(volatile uint32_t *)d = lo >> sh | hi << (32 - sh);
            hi = lo;
        }
    }
    for (; n >= 4; n -= 4) {
        d -= 4;
        s -= 4;
        *(volatile uint32_t *)d = word(s);
    }
    for (; n; n--) {
        put(--d, byte(--s));
    }
    return vd;
}
