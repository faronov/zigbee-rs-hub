# Catalog signing keys

`zdef-catalog-ed25519.pub.pem` is the public half of the Ed25519 key that signs
the device-definition catalog released by
[faronov/zigbee-rs-definitions](https://github.com/faronov/zigbee-rs-definitions)
(GitHub Actions secret `ZDEF_SIGNING_KEY`, created 2026-11-20). The hub firmware
embeds it and rejects catalogs, banks and shards whose manifest signature does
not verify (docs/device-support.md §9).

Raw 32-byte public key (hex):

```
ff931767df347a7bccd14b69602d4eb7841ef8503f771248b717f4554f63c6a2
```

The private key is kept offline by the maintainer and never committed. A
second key slot in the firmware is reserved for rotation.

# Release manifest signing key

`release-manifest-ed25519.pub.pem` (not created yet) is the public half of
the Ed25519 key that signs the `release-manifest.json` of the hub's
releases (`hub-v*`, `.github/workflows/hub-release.yml`) and of zigbee-rs's
NCP releases (`ncp-v*`, its `ncp-release.yml`): `release-manifest.json.sig`,
made by `tools/sign-manifest.py` (here) and `esp_release.py sign-manifest`
(zigbee-rs). `crates/hub-update/build.rs` reads this file (and
`release-manifest-ed25519-2.pub.pem`, a rotation key) into
`hub_update::release::RELEASE_KEYS`, which the S3's updater (safeboot,
docs/safeboot.md) verifies signatures with. Without the file it reports
releases as `unchecked`; with it a bad signature, an unknown key or a
release without a signature is refused.

Once, by the maintainer (the private key stays offline, never committed):

```sh
openssl genpkey -algorithm ed25519 -out release-manifest-ed25519.pem
gh secret set RELEASE_MANIFEST_SIGNING_KEY -R faronov/zigbee-rs-hub < release-manifest-ed25519.pem
gh secret set RELEASE_MANIFEST_SIGNING_KEY -R faronov/zigbee-rs < release-manifest-ed25519.pem
openssl pkey -in release-manifest-ed25519.pem -pubout -out keys/release-manifest-ed25519.pub.pem
git add keys/release-manifest-ed25519.pub.pem   # commit it: the next build checks signatures
```

The release workflow verifies its signature with this file and fails on
a mismatch (the secret and the committed key must be one pair).

**Unsigned releases for now.** Neither the key nor the secret exists yet:
`hub-release.yml` has `ALLOW_UNSIGNED: "1"`, so a tagged release without
them is published with warnings, its `release-manifest.json` carries
`"signature": "unsigned"` and its notes say so (hub 0.5.0 is such a
release). Its updater is built without a key and installs every release
`unchecked`; the updater is never updated in the field, so **a unit whose
updater was built without a key stays `unchecked` until the updater itself
is reflashed over USB** (the web flasher's install or esptool's
`zrh-safeboot-…` write, keeping `nvs` and `hubdata`) from a release built
with the key. Once the key exists, set `ALLOW_UNSIGNED: "0"` (strict): a
tagged release then fails without the committed public key or without the
secret. Dry runs and CI only warn either way. Release both repositories
once with the secret before shipping a hub with the key.
