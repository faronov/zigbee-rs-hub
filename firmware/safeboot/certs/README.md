# The updater's TLS roots

The updater (safeboot) trusts only these root certificates (DER), not
ESP-IDF's certificate bundle (18 KB in the image): the hosts its online
install connects to chain to them.

| Host | Chain (2026-12) | Root here |
|---|---|---|
| `github.com` (release download URLs) | Sectigo Public Server Authentication Root E46, cross-signed by | `usertrust-ecc.der` (also `sectigo-e46.der`) |
| `release-assets.githubusercontent.com`, `objects.githubusercontent.com` (the assets) | Let's Encrypt | `isrg-root-x1.der` (also `isrg-root-x2.der`) |

Kept for a change of GitHub's CA: `usertrust-rsa.der`, `sectigo-r46.der`,
`digicert-g2.der` (GitHub's earlier chain).

Taken from ESP-IDF v5.5.1's `components/mbedtls/esp_crt_bundle/cacrt_all.pem`
(Mozilla's list) with `openssl x509 -outform DER`. Check a host's chain with
`openssl s_client -connect github.com:443 -showcerts`. If GitHub moves to a
root not here, the online install fails with a TLS error and uploads still
work; add the root and release the updater.
