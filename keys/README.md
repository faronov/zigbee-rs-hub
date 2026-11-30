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

`release-manifest-ed25519.pub.pem` (not created yet) will be the public half
of the Ed25519 key that signs the `release-manifest.json` of the hub's
releases (`hub-v*`, `.github/workflows/hub-release.yml`) and of zigbee-rs's
NCP releases (`ncp-v*`, its `ncp-release.yml`): `release-manifest.json.sig`,
made by `tools/sign-manifest.py` (here) and `esp_release.py sign-manifest`
(zigbee-rs). The hub's online update check (docs/device-support.md §14.12)
verifies it with the keys in `hub_app::online::RELEASE_KEYS`; until a key is
there it reports releases as `unchecked`, and until the secrets exist the
releases are unsigned (the workflows warn).

Once, by the maintainer (the private key stays offline, never committed):

```sh
openssl genpkey -algorithm ed25519 -out release-manifest-ed25519.pem
gh secret set RELEASE_MANIFEST_SIGNING_KEY -R faronov/zigbee-rs-hub < release-manifest-ed25519.pem
gh secret set RELEASE_MANIFEST_SIGNING_KEY -R faronov/zigbee-rs < release-manifest-ed25519.pem
openssl pkey -in release-manifest-ed25519.pem -pubout -out keys/release-manifest-ed25519.pub.pem
tools/sign-manifest.py --pubkey-hex --key release-manifest-ed25519.pem
```

then commit the public key and put the printed hex into `RELEASE_KEYS` slot
0 (`crates/hub-app/src/online/mod.rs`); slot 1 is reserved for rotation.
Release both repositories once with the secret before shipping a hub with
the key: older unsigned releases are still offered (as `unsigned`), a bad
signature is refused.
