### Changes

- **zrh-gw03 about 5.8 KB smaller**: no unused ARIA cipher and a smaller
  SHA-256 software fallback when the ESP32's hardware is busy. The updater
  keeps its own TLS configuration
  ([docs/zb-gw03.md](docs/zb-gw03.md#size-and-memory)).
