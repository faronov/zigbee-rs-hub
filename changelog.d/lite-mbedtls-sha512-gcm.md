### Changes

- **Lite edition images about 7 KB smaller**: ESP-IDF's mbedTLS without
  SHA-512 and GCM, which nothing in them uses (no TLS; Wi-Fi WPA2-Personal
  and its PMF use SHA-1, SHA-256 and AES-CMAC)
  ([docs/lite-edition.md](docs/lite-edition.md#size)).
