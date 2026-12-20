### Changes

- **Lite edition images about 7 KB smaller**: ESP-IDF's mbedTLS without
  SHA-512 and GCM, which nothing in them uses (no TLS; Wi-Fi WPA2-Personal
  and its PMF use SHA-1, SHA-256 and AES-CMAC)
  ([docs/lite-edition.md](docs/lite-edition.md#size)).
- **zrh-gw03 about 2.5 KB smaller still**: its sdkconfig leaves out outgoing
  IP fragmentation, static DHCP leases on the setup access point, `.local`
  names through DNS, Wi-Fi power saving while disconnected and the SPI
  flash vendor drivers, none of which it uses
  ([docs/zb-gw03.md](docs/zb-gw03.md#size-and-memory)).
