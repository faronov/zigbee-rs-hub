**English** | [Русский](README.ru.md)

# The pinned TLS roots

The updater (safeboot) and the hubs' own catalog download
(`hub_app::catalog::sync`, images with TLS) trust only these root
certificates (DER, `hub_update::roots::GITHUB`), not ESP-IDF's certificate
bundle (18 KB in the image): the hosts they connect to chain to them.

| Host | Chain (2026-12) | Root here |
|---|---|---|
| `github.com` (release download URLs) | Sectigo Public Server Authentication Root E46, cross-signed by | `usertrust-ecc.der` (also `sectigo-e46.der`) |
| `release-assets.githubusercontent.com`, `objects.githubusercontent.com` (the assets) | Let's Encrypt | `isrg-root-x1.der` (also `isrg-root-x2.der`) |
| `faronov.github.io` (GitHub Pages: the definitions catalog's mirror) | Let's Encrypt YR1, ISRG Root YR (cross-signed by ISRG Root X1) | `isrg-root-yr.der` (also `isrg-root-x1.der`) |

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
root not here, the online install and the catalog download fail with a TLS
error and uploads still work; add the root and release the updater and the
hubs.
