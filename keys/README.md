**English** | [Русский](README.ru.md)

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

# Release keys

`release-manifest-ed25519.pub.pem` (slot 0, the current key) and
`release-manifest-ed25519-2.pub.pem` (slot 1, the next key, kept offline
for a rotation) are the public halves of the Ed25519 release key that signs
the `release-manifest.json` and the image statements (`image-signatures.json`)
of the hub's releases (`hub-v*`) and of zigbee-rs's NCP releases (`ncp-v*`)
([docs/release-signing.md](../docs/release-signing.md)). Created by the
maintainer on 2026-12-05:

| Slot | File | Key id | Raw public key (hex) |
|---|---|---|---|
| 0, current (signs) | `release-manifest-ed25519.pub.pem` | `9f5af66f6b888699` | `cc7005fc5da1e02f873335f7fd11d68ad93e722a6d080442622d817a5e063de0` |
| 1, next (offline, for a rotation) | `release-manifest-ed25519-2.pub.pem` | `67bc87d9f9844409` | `9b28e5b2be4c0a5837cf309d9c895a5c6912a9d0cc3e106edc37b9d69d7ab4dd` |

The same two files are in faronov/zigbee-rs `keys/` (the web flasher's
anchors) and the same hex strings in faronov/ha-zigbee-rs-hub
`custom_components/zigbee_rs_hub/release_keys.py`. The private keys are
never committed and never leave the maintainer's machine except as the
environment secret `RELEASE_MANIFEST_SIGNING_KEY` (the current key) of the
protected environment `release-signing`.

`crates/hub-update/build.rs` compiles both files into every image
(`hub_update::release::RELEASE_KEYS`): the updater checks online installs
with them, the hub application the statements of uploads
(`firmware/begin`, `ncp/update/begin`), and every updater image carries
them in its trust marker (`release-images.py` checks it). A file missing
leaves its slot empty; without both, images report `unchecked`.

`hub-release.yml` refuses a production tag (`hub-vX.Y.Z`, `-rc.N`) without
`release-manifest-ed25519.pub.pem`; only a `-dev.N` development build is
published unsigned. The `sign` job verifies its signature with these files
(the secret and the committed key must be one pair), and `publish` again.

Get a key's id (signatures name it) and its raw hex (Home Assistant's
anchor):

```sh
python3 tools/sign-manifest.py --key-id --pubkey keys/release-manifest-ed25519.pub.pem
python3 tools/sign-manifest.py --pubkey-hex --pubkey keys/release-manifest-ed25519.pub.pem
```

**Updaters built before the keys** (`zrh-safeboot` 0.1.0 of hub 0.5.0,
0.1.1 of hub 0.6.0, 0.1.2 of builds from main after it) have no key and
install releases `unchecked`; an updater is never updated in the field, so
they keep doing so until reflashed over USB from a signed release
(docs/release-signing.md lists the command per board; the web flasher's
Update keeps `nvs` and `hubdata`). `firmware/status` `trust.updater` says
`keyless` for them.
