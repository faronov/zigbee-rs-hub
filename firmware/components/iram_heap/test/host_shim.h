/* What words.c takes from the Xtensa headers and the ROM, for its host test
 * (tools/test_iram_heap.py). */
#pragma once

#include <stddef.h>

#define XCHAL_EXCM_LEVEL 3
#define XTOS_SET_INTLEVEL(level) 0u
#define XTOS_RESTORE_INTLEVEL(level) ((void)(level))

/* The ROM's memcpy, upwards. */
static inline void *copy_up(void *d, const void *s, size_t n)
{
    for (size_t i = 0; i < n; i++) {
        ((unsigned char *)d)[i] = ((const unsigned char *)s)[i];
    }
    return d;
}
