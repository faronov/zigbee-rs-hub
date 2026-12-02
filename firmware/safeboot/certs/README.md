# The updater's TLS roots

The updater (safeboot) trusts only these root certificates (DER), not
ESP-IDF's certificate bundle (18 KB in the image): the hosts its online
install connects to chain to them.

| Host | Chain (2026-12) | Root here |
|---|---|---|
| `github.com` (release download URLs) | Sectigo Public Server Authentication Root E46, cross-signed by | `usertrust-ecc.der` (also `sectigo-e46.der`) |
| `release-assets.githubusercontent.com`, `objects.githubusercontent.com` (the assets) | Let's Encrypt | `isrg-root-x1.der` (also `isrg-root-x2.der`) |

Kept for a change of GitHub's CA: `usertrust-rsa.der`, `sectigo-r46.der`,
`digicert-g2.der` (GitHub's earlier chain). Kept for Let's Encrypt's next
roots (an updater is never updated in the field): `isrg-root-yr.der`
(ISRG Root YR, RSA, SHA-256 E5:7B:7E:6F:…:A8:6F) and `isrg-root-ye.der`
(ISRG Root YE, ECDSA P-384, SHA-256 E1:4F:FC:AD:…:56:66), from
`https://letsencrypt.org/certs/gen-y/root-y{r,e}.der` (2025-09-03 to
2045-09-02).

Taken from ESP-IDF v5.5.1's `components/mbedtls/esp_crt_bundle/cacrt_all.pem`
(Mozilla's list) with `openssl x509 -outform DER`. Check a host's chain with
`openssl s_client -connect github.com:443 -showcerts`. If GitHub moves to a
root not here, the online install fails with a TLS error and uploads still
work; add the root and release the updater.
