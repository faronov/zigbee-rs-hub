/* words.c against the C library, at every alignment and overlap. */
#include <stdint.h>
#include <stdio.h>
#include <string.h>

int __wrap_memcmp(const void *a, const void *b, size_t n);
void *__wrap_memmove(void *d, const void *s, size_t n);

#define N 64

static int sign(int x)
{
    return (x > 0) - (x < 0);
}

int main(void)
{
    static uint8_t a[N] __attribute__((aligned(4))), b[N];
    uint32_t seed = 1;
    for (unsigned d = 0; d < N; d++) {
        for (unsigned s = 0; s < N; s++) {
            for (unsigned n = 0; d + n <= N && s + n <= N; n++) {
                for (unsigned i = 0; i < N; i++) {
                    seed = seed * 1103515245u + 12345u;
                    a[i] = b[i] = (seed >> 16 & 1) ? 0xFF : (uint8_t)(seed >> 30);
                }
                if (sign(__wrap_memcmp(a + d, a + s, n)) != sign(memcmp(b + d, b + s, n))) {
                    printf("memcmp %u %u %u\n", d, s, n);
                    return 1;
                }
                void *r = __wrap_memmove(a + d, a + s, n);
                memmove(b + d, b + s, n);
                if (r != a + d || memcmp(a, b, N) != 0) {
                    printf("memmove %u %u %u\n", d, s, n);
                    return 1;
                }
                /* Equal blocks. */
                if (n && (__wrap_memmove(a + d, b + d, n), __wrap_memcmp(a + d, b + d, n) != 0)) {
                    printf("equal %u %u\n", d, n);
                    return 1;
                }
            }
        }
    }
    puts("ok");
    return 0;
}
