# Release signing

How hub and NCP releases are signed, who checks the signatures and with
which key, how keys are rotated, revoked or recovered, and what an already
installed hub needs. The last section is the maintainer's checklist for
creating the keys.

It applies to the hub (`hub-v*` tags, this repository,
`.github/workflows/hub-release.yml`) and to the zigbee-rs NCP
(`ncp-v*` tags, faronov/zigbee-rs `ncp-release.yml`). Consumers are the
hub's updater (`firmware/safeboot`), the hub application itself, the Home
Assistant integration (faronov/ha-zigbee-rs-hub) and the web flasher
(faronov/zigbee-rs `tools/flasher_site.py`, `docs/flasher/`).

## What it protects, and what it does not

Four properties are kept apart:

| Property | What provides it | What it does not prove |
|---|---|---|
| **Integrity** (the bytes are the ones listed) | SHA-256 in `release-manifest.json` and `SHA256SUMS`, checked by every installer while it writes | where the list came from: anyone who can change a release can change the list too |
| **Authenticity** (the release key made the list) | an Ed25519 signature checked against a public key **provisioned independently of the release**: compiled into the firmware, shipped with the integration, committed to the flasher's repository | that the code is good, or that the key was not stolen |
| **Authorization** (who may install) | the hub's API token (uploads, `firmware/*`, `ncp/update/*`, the updater's `POST`s); physical presence (USB, the console) | anything about the image |
| **Recovery** (getting a working hub back) | the updater (`factory`), the last good release, local uploads, USB | authenticity: a local upload is accepted without a signature, and says so |

A checksum from the same release is not an anchor: an attacker who can
replace the image can replace its checksum. Every consumer therefore
checks the signature against a key it got some other way.

Not in scope: secure boot and flash encryption (the ESP32 can still be
reflashed over USB by anyone with the board; that is the recovery path),
confidentiality of Wi-Fi credentials sent over the open setup access point
(docs/safeboot.md, `crates/hub-core/src/setup.rs`), signing of container
images (the container is built from the signed Linux binaries; the image
digest itself is not signed).

## Keys

| Key | Type | Signs | Secret (environment `release-signing`) | Public key / anchor |
|---|---|---|---|---|
| **Release key**, current | Ed25519 | `release-manifest.json.sig` and `image-signatures.json` of `hub-v*` and `ncp-v*` releases | `RELEASE_MANIFEST_SIGNING_KEY` in both repositories | `keys/release-manifest-ed25519.pub.pem` (slot 0) |
| **Release key**, next | Ed25519 | nothing until a rotation; kept offline | none | `keys/release-manifest-ed25519-2.pub.pem` (slot 1) |
| NCP firmware key | ECDSA P-256 (MCUboot `imgtool`) | the NCP's `FW_*` update file (the NCP checks it before it installs an update over ZRHP) | `NCP_FW_SIGNING_KEY` (faronov/zigbee-rs) | `bootloaders/keys/own-ec-p256.xy.hex` in the NCP firmware (zigbee-rs) |
| Catalog key | Ed25519 (COSE) | the device-definition catalog (faronov/zigbee-rs-definitions) | `ZDEF_SIGNING_KEY` | `keys/zdef-catalog-ed25519.pub.pem` |

Why Ed25519: small keys and signatures (32 and 64 bytes), deterministic
signing (no RNG at signing time), no parameters to get wrong, and a small
verifier (`ed25519-compact`, already in the updater). OpenSSL 3 signs it
(`tools/sign-manifest.py`), Python's `cryptography` (Home Assistant) and
WebCrypto (current Chrome and Edge, the web flasher) verify it.

**One release key family for both repositories.** The hub's updaters check
hub and NCP releases with the same anchors; a second family would double
the keys to guard without separating much (both repositories belong to the
same maintainer and account). Domain separation is in what is signed:
every check names the repository, the tag prefix (`hub-v`, `ncp-v`), the
board and the file's role, so a signed NCP file is never accepted as a hub
image or the other way round (`hub_update::statement::Expect`).

**Key id**: the first 8 bytes of SHA-256 of the raw 32-byte public key,
in hex (`tools/sign-manifest.py --key-id`); every signature names it.

## What is signed

A production release (below) carries, besides its files:

1. **`release-manifest.json.sig`**: `{"alg": "ed25519", "key_id": "…",
   "signature": "<base64>"}` over the exact bytes of
   `release-manifest.json`. The manifest names every file's name, size and
   SHA-256: the images, the updater, the bootloader and partition tables,
   the ELF archive, the Linux binaries (`extra_files`, added before
   signing). One signature covers all of them. Consumers that can hold the
   whole manifest check this (the updater's online install, Home
   Assistant, the web flasher).
2. **`image-signatures.json`**: one signed **statement** per file the
   manifest lists, for the updaters that take an upload and cannot hold a
   44 KB manifest (more than an ESP hub's WebSocket frame): the hub's own
   A/B update (`firmware/begin`) and its NCP updaters (`ncp/update/begin`).
   A statement is exactly eight lines:

   ```text
   zigbee-rs-release-image 1
   repository faronov/zigbee-rs
   tag ncp-v0.1.8
   board thread-br-h2-ncp
   role app
   name zrhp-ncp-h2-br-0.1.8-app.bin
   size 760160
   sha256 38f8d840e5deaf3e6e95c9eef02197766722b11ec95ead53981e61f35fc7d931
   ```

   signed like the manifest. Files of `boards[].files.<role>`
   (`fw_update.file`: role `fw_update`), `gecko_images[].file` (role
   `file`), `ti_images[]`/`nrf_images[].files.<role>`, `extra_files[]`
   (board `-`, role `extra`). The text has one canonical form
   (`hub_update::statement::Statement::parse` refuses any other), and the
   same string is a test vector on both sides (`statement/tests.rs`,
   `tools/test_sign_manifest.py`).
3. **NCP `FW_*` update files** (zigbee-rs): MCUboot envelopes signed with
   the P-256 key; the NCP firmware refuses an unsigned or foreign one over
   `FW_*` (serial flashing is not affected). A production NCP release fails
   without them.

`SHA256SUMS` is not signed: it is a convenience list, and its entries for
`release-manifest.json.sig` and `image-signatures.json` are added after
signing.

## Channels

| Tag | Channel | Signed | Published as | Offered as an update |
|---|---|---|---|---|
| `hub-vX.Y.Z`, `ncp-vX.Y.Z` | `stable` | always: the release fails without it | release | yes |
| `…-rc.N`, `…-beta.N` (any suffix not starting with `dev`) | `prerelease` | always | pre-release | no (only by an explicit tag) |
| `…-dev.N` | `dev` | **never** | pre-release titled "development build, unsigned"; manifest `"signature": "unsigned"`, `"channel": "dev"` | never |

A development build is visibly separate rather than signed with the
production key: it never verifies anywhere, so a keyed updater, Home
Assistant and the web UI do not install it as an update. It is installed
over USB or as a local upload, labelled `unauthenticated`. Dry runs (pull
requests, `workflow_dispatch`) never touch the release key; they rehearse
the signing on a copy with a throwaway key made in the job.

## The protected signing step

Both release workflows have the same shape:

1. **build** jobs compile and assemble without any secret;
2. **assemble** (`hub-release.yml`) / **release** (`ncp-release.yml`)
   produce the release set (manifest, notes, `SHA256SUMS`; the hub adds the
   Linux binaries to the manifest) without any secret;
3. **sign** runs in the GitHub environment **`release-signing`**: it waits
   for a **required reviewer**, it is limited to the release tags
   (deployment policy `hub-v*` / `ncp-v*`), and only it can read the
   environment secrets. It checks out the tagged commit, refuses a set that
   is not this tag's and commit's or is already signed, refuses to run if
   the environment has no required reviewer (GitHub would create a missing
   environment unprotected), signs (NCP: the `FW_*` files first, then the
   manifest), and **verifies the result with the committed public keys**:
   the secret and `keys/` must be one pair;
4. **publish** (`contents: write`, no signing secret) verifies again with the
   committed keys and `SHA256SUMS` before `gh release create`; a production
   release without a verifying signature is never published, a development
   build only unsigned.

A production tag **fails closed**: without `keys/release-manifest-ed25519.pub.pem`
the build fails at once (its updaters would never check signatures), and
without the environment secret the sign job fails. `ALLOW_UNSIGNED` is
gone.

## Trust anchors: who checks what

| Consumer | Checks | Anchor (where the public key comes from) | Changes when |
|---|---|---|---|
| **Updater** (`zrh-safeboot`, `factory`: S3 boards, lite edition), online install | manifest signature; the board's file's size and SHA-256 | `RELEASE_KEYS` compiled from `keys/` (`crates/hub-update/build.rs`), named in its **trust marker** | **only a USB reflash** of the updater (it is never updated in the field) |
| **Hub application**: `firmware/begin` (Dongle Max, SLZB-06), `ncp/update/begin` (H2, MG24, TI radio) | the upload's statement (`release`), then its SHA-256 | `RELEASE_KEYS` of the running hub image | every hub update |
| **Home Assistant** hub and NCP update entities | manifest signature, then the image's SHA-256 from the signed manifest; passes the statement on to the hub | `custom_components/zigbee_rs_hub/release_keys.py` | every integration update (HACS) |
| **Web flasher**, site build | manifest and statement signatures before a release is mirrored; a bad one fails the site build | `keys/` of faronov/zigbee-rs | every site build |
| **Web flasher**, the page | the mirrored manifest's signature (WebCrypto Ed25519) and the board's files against it before the install button is offered | the keys the site build put in `releases.json` | every site build |
| **Hub web UI** | nothing itself (no WebCrypto on plain HTTP): it passes the statement from `releases.json` with the upload and shows the hub's verdict | (the hub's) | — |
| **NCP firmware**, `FW_*` update | MCUboot signature | `own-ec-p256.xy.hex` (+ `KEY2`/`KEY3` slots) compiled into the NCP | an NCP update |

Verdicts, everywhere the same words:

- `verified`: signed by a trusted key (the key id is shown);
- `unsigned`: the release has no signature (a development build, or one
  from before signing) — a keyed updater, Home Assistant and the web
  flasher's install refuse it as an update;
- `unchecked`: this consumer has no anchor (an updater or integration built
  before the keys existed) — it installs, and says it could not check;
- `unauthenticated`: a local upload without a statement — accepted (the
  offline and recovery path), never shown as verified;
- a bad signature, an unknown key, another repository, tag prefix, board,
  role, size or SHA-256: refused before anything is written
  (`verification_failed`).

## Rotation

Every image carries **two** anchors: the current key (slot 0) and the next
one (slot 1). The next key's private half is generated with the current
one and stays offline (never a secret, never on a CI runner).

Planned rotation (or the current key is lost but not compromised):

1. Release R signs with *current*; its images trust *current* and *next*.
2. Put *next* into the environment secret; sign release R+1 with it. Every
   consumer from R on verifies it already (slot 1).
3. Generate a new spare *next2*. In R+1 (or R+2) commit `keys/`: slot 0 =
   *next*, slot 1 = *next2* (and the same in Home Assistant and
   faronov/zigbee-rs). *current* is no longer an anchor of new images.

Updaters are never updated in the field: one built with {*current*,
*next*} keeps verifying releases signed with *next* (good) but will not
verify one signed with *next2*. Before signing with *next2*, its users need
a USB reflash of the updater; the hub shows that state (`trust.updater:
other_keys`, below). Keep rotations rare and announce them in the
CHANGELOG.

## Revocation (a key is compromised)

There is no online revocation list: every check is offline. Revoking a key
means removing it as an anchor:

1. stop using it (delete the environment secret), rotate to *next* as above
   and remove the compromised key from `keys/` in both repositories and from
   Home Assistant's `release_keys.py` at once;
2. new hub images, the integration and the web flasher stop trusting it
   with their next update;
3. **updaters in the field keep trusting it** until reflashed: tell users
   (release notes, a security advisory) to reflash the updater over USB.
   An attacker with the key must also serve the release from the official
   repository's download URLs, which needs the GitHub account.

A persisted "seen the next key, refuse the old one" ratchet in the updater
would close the gap without a reflash, but the updater deliberately never
writes NVS; it is a possible follow-up, not implemented.

## Recovery if a private key is lost

- **Current key lost** (not leaked): sign with *next* (its backup); every
  consumer from the first keyed release trusts it already. Then rotate
  (generate a new *next*).
- **Both keys lost**: no new release verifies on keyed updaters, keyed
  Home Assistant or the web flasher. Generate a new pair, commit it, release;
  hubs install that release by **local upload** (the updater's `POST
  /upload`, the web UI's upload, `tools/safeboot-upload.py` over USB:
  `unauthenticated`) or by USB, which also installs an updater with the new
  anchors. The integration and the flasher update normally.
- Backups exist to make this rare: two encrypted offline copies of each
  private key (checklist).

## Hubs installed before signing (keyless updaters)

Every updater released before the first signed release (`zrh-safeboot`
0.1.0: the Thread BR board's S3 from hub 0.5.0, the lite edition's
updaters) was built without a key: it installs every release
**`unchecked`** and **is never replaced by an online update** (the updater
only writes `ota_0`). An application update alone cannot give it an
anchor. What needs a key:

| Board | How to put a keyed updater on it (keeps `nvs` and `hubdata`: settings, network, devices) |
|---|---|
| Thread BR board, S3, 4 MB | the web flasher's **Update** (not Erase) of the first signed release, or `esptool --chip esp32s3 --port <PORT> write-flash 0x10000 zrh-safeboot-<v>-4mb.bin` |
| Thread BR board, S3, 8 MB | the web flasher's **Update**, or `esptool --chip esp32s3 --port <PORT> write-flash 0x20000 zrh-safeboot-<v>-8mb.bin` |
| HMG-01 Plus (lite) | `esptool --chip esp32 --port <PORT> write-flash 0x10000 zrh-safeboot-<v>-lite.bin` (the web flasher's lite install erases everything) |
| Zigbee Bridge Pro | `esptool … write-flash 0x10000 zrh-safeboot-<v>-zbbp.bin` through the header's adapter |
| Dongle Max, SLZB-06 (A/B slots, no updater) | nothing: the hub application checks statements itself after an ordinary update |

**How the user is told.** The updater carries a trust marker (the release
keys it trusts) at a fixed place of its image
(`hub_update::release::TRUST_OFFSET`, ESP-IDF's custom app description);
`release-images.py` refuses to package an updater whose marker is not the
committed keys. The hub reads the marker from `factory` and reports
`firmware/status` `trust`:

```json
"trust": {"release_keys": ["…"], "updater_keys": [], "updater_marker": false, "updater": "keyless", "reflash": true}
```

`updater`: `keyed` (checks with a key of this release), `keyless` (no key:
no marker at all, as in 0.1.0, or one without keys), `other_keys` (keys,
none of this image's: a rotation it predates). The hub's web UI shows it
next to the updater's version; Home Assistant raises a repair issue with
the commands above; the updater's own page says so too. Uploads (local or
through Home Assistant) keep working on every updater, keyed or not.

## Offline and local recovery

Never removed, never called verified:

- the updater's `POST /upload` (API token) and its USB console upload
  (physical access) — `/status` `signature: unauthenticated`;
- `firmware/begin` / `ncp/update/begin` without `release` — `authenticity:
  unauthenticated`;
- USB with the web flasher or esptool.

The API token authorizes them; nothing vouches for the file. Home
Assistant's `ncp_update` action with a URL or a path is such an upload.

## Checklist for the maintainer

Run once, on a trusted machine, outside the repositories and outside any
synced folder. Nothing here is ever committed except the `*.pub.pem`
files and the hex anchors. The agents and CI never see the private keys.

**1. Generate the release keys** (current and next; OpenSSL 3):

```sh
umask 077
mkdir -p ~/zigbee-rs-release-keys && cd ~/zigbee-rs-release-keys
openssl genpkey -algorithm ed25519 -out release-current.pem
openssl genpkey -algorithm ed25519 -out release-next.pem
openssl pkey -in release-current.pem -pubout -out release-manifest-ed25519.pub.pem
openssl pkey -in release-next.pem    -pubout -out release-manifest-ed25519-2.pub.pem
HUB=~/zboss_opensource/zigbee-rs-hub    # a checkout of faronov/zigbee-rs-hub
python3 $HUB/tools/sign-manifest.py --key-id \
    --pubkey release-manifest-ed25519.pub.pem --pubkey release-manifest-ed25519-2.pub.pem
python3 $HUB/tools/sign-manifest.py --pubkey-hex \
    --pubkey release-manifest-ed25519.pub.pem --pubkey release-manifest-ed25519-2.pub.pem
```

Write the two key ids down (release notes and support compare them).

**2. Back up the private keys**, encrypted, in two places offline (e.g. a
password manager's secure note or attachment, and a USB stick kept apart):

```sh
openssl pkey -in release-current.pem -aes256 -out release-current.enc.pem
openssl pkey -in release-next.pem    -aes256 -out release-next.enc.pem
# test a restore: openssl pkey -in release-current.enc.pem -noout && echo ok
```

Keep `NCP_FW_SIGNING_KEY`'s P-256 key (the private half of
`bootloaders/keys/own-ec-p256.xy.hex`) backed up the same way.

**3. Create the protected environments** (required reviewer: you; release
tags only):

```sh
ME=$(gh api users/faronov --jq .id)
for repo in faronov/zigbee-rs-hub faronov/zigbee-rs; do
  gh api -X PUT "repos/$repo/environments/release-signing" --input - <<EOF
{"reviewers": [{"type": "User", "id": $ME}], "prevent_self_review": false,
 "deployment_branch_policy": {"protected_branches": false, "custom_branch_policies": true}}
EOF
done
gh api -X POST repos/faronov/zigbee-rs-hub/environments/release-signing/deployment-branch-policies -f name='hub-v*' -f type=tag
gh api -X POST repos/faronov/zigbee-rs/environments/release-signing/deployment-branch-policies -f name='ncp-v*' -f type=tag
```

**4. Set the environment secrets** (environment secrets only; there must
be no repository secret of these names):

```sh
gh secret set RELEASE_MANIFEST_SIGNING_KEY --env release-signing -R faronov/zigbee-rs-hub < release-current.pem
gh secret set RELEASE_MANIFEST_SIGNING_KEY --env release-signing -R faronov/zigbee-rs     < release-current.pem
gh secret set NCP_FW_SIGNING_KEY           --env release-signing -R faronov/zigbee-rs     < own-ec-p256.pem
gh secret list --env release-signing -R faronov/zigbee-rs-hub
gh secret list --env release-signing -R faronov/zigbee-rs
gh secret list -R faronov/zigbee-rs-hub; gh secret list -R faronov/zigbee-rs   # no repository-level copies
```

Then remove the unencrypted `release-current.pem` and `release-next.pem`
(the encrypted backups stay): `rm -P release-current.pem release-next.pem`
(macOS; `shred -u` on Linux).

**5. Commit the public keys** (each in its own pull request):

| Repository | Files |
|---|---|
| faronov/zigbee-rs-hub | `keys/release-manifest-ed25519.pub.pem`, `keys/release-manifest-ed25519-2.pub.pem` (every image built afterwards checks signatures) |
| faronov/zigbee-rs | `keys/release-manifest-ed25519.pub.pem`, `keys/release-manifest-ed25519-2.pub.pem` (the web flasher's anchors; `ncp-release.yml` verifies with them) |
| faronov/ha-zigbee-rs-hub | the two hex strings of step 1 in `custom_components/zigbee_rs_hub/release_keys.py` `RELEASE_KEYS` (current first) |

**6. Order of the first signed releases**

1. merge the keys into faronov/zigbee-rs; tag the next `ncp-v…` (signed,
   `FW_*` signed); approve the `sign` job;
2. merge the keys into this repository; tag the next `hub-v…`; approve;
   check its notes say **Signed** with your key id, and its updaters'
   trust marker (`release-images.py` refuses otherwise);
3. reflash the updater of each existing S3 / lite hub over USB (above);
   `firmware/status` `trust.updater` becomes `keyed`;
4. release the Home Assistant integration with `RELEASE_KEYS`: from then on
   it installs only verified releases.

Until step 4, Home Assistant reports releases as `unchecked`. Tagging a
production release before steps 3–5 fails (by design); a `-dev.N` tag
still publishes an unsigned development build.
