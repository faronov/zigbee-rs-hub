#pragma once

// WPA2 and PMF need AES-CMAC, not ARIA, pulled in by the generic cipher table.
#undef MBEDTLS_ARIA_C

// Smaller software fallback when the classic ESP32's SHA engine is busy.
#define MBEDTLS_SHA256_SMALLER
