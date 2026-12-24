**English** | [Русский](release-signing.ru.md)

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
| **Release key**, current, id `9f5af66f6b888699` | Ed25519 | `release-manifest.json.sig` and `image-signatures.json` of `hub-v*` and `ncp-v*` releases | `RELEASE_MANIFEST_SIGNING_KEY` in both repositories | `keys/release-manifest-ed25519.pub.pem` (slot 0) |
| **Release key**, next, id `67bc87d9f9844409` | Ed25519 | nothing until a rotation; kept offline | none | `keys/release-manifest-ed25519-2.pub.pem` (slot 1) |
| NCP firmware key | ECDSA P-256 (MCUboot `imgtool`) | the NCP's `FW_*` update file (the NCP checks it before it installs an update over ZRHP) | `NCP_FW_SIGNING_KEY` (faronov/zigbee-rs) | `bootloaders/keys/own-ec-p256.xy.hex` in the NCP firmware (zigbee-rs; rotated 2026-12-05, faronov/zigbee-rs#66: loaders and images built before it trust only the lost first key) |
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
   `release-manifest.json`. From 0.7.1 the release has **two manifests**
   (`tools/release-images.py`):
   - `release-manifest-full.json`: everything about the release, every
     file's name, size and SHA-256 (the images, the updater, the
     bootloader and partition tables, the ELF archive, the Linux binaries
     and the hub's compatibility passport, `extra_files`) and per board its
     install steps, notes, radio and checks. The web flasher, the
     compatibility passport and the release notes read it.
   - `release-manifest.json`, the one signed: the release's identity
     (tag, version, channel, commit, trusted keys) and per board its id,
     family, edition, PSRAM variant, versions and its app file (and NCP
     in-band update file), plus the full manifest's size and SHA-256 in
     `extra_files` (role `full release manifest`). The signature covers
     the full manifest through that entry, so one signature still covers
     every file. The updaters' online install, Home Assistant and the hub
     read this one.

   The signed manifest is kept within **32 KiB**
   (`UPDATER_MANIFEST_MAX`; the release fails otherwise): the updaters up
   to zrh-safeboot 0.2.0 read it whole into a buffer that doubles from
   4 KiB, and on the classic ESP32 (no PSRAM, largest free block about
   110 KB) anything over 64 KiB asks for 128 KiB. Hub 0.7.0's single
   84 KB manifest restarted those updaters
   ([safeboot.md](safeboot.md#hub-070-and-the-classic-esp32s-updaters)).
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
   is not this tag's and commit's, is already signed or (the hub) is not the
   one **assemble** recorded the SHA-256 of, refuses to run if
   the environment has no required reviewer (GitHub would create a missing
   environment unprotected), signs (NCP: the `FW_*` files first, then the
   manifest), and **verifies the result with the committed public keys**:
   the secret and `keys/` must be one pair;
4. **docker-push** (hub only; `packages: write`, no signing secret) pushes
   the container image (`ghcr.io/faronov/zigbee-rs-hub:<version>`, and
   `:latest` for a stable release) after `sign`: built from the release
   set's own Linux binaries, each checked against the manifest after the
   manifest's signature was verified with the committed keys. A production
   tag whose signing failed or was refused pushes no image, so the Home
   Assistant add-on never pulls one; the job `docker` before it only builds
   and runs the image on each platform. A development build's image is
   pushed after `assemble`, as before;
5. **publish** (`contents: write`, no signing secret) verifies again with the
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
| **Updater** (`zrh-safeboot`, `factory`: S3 boards, lite edition), online install | manifest signature; the board's file's size and SHA-256 | `RELEASE_KEYS` compiled from `keys/` (`crates/hub-update/build.rs`), named in its **trust marker** | a USB reflash of the updater, or (hubs after 0.7.1) the hub's install of the updater (it never updates itself) |
| **Hub application**, `firmware/updater/begin` (the safeboot layouts: the updater's own install, [safeboot.md](safeboot.md#updating-the-updater)) | the statement of the board's updater file (role `safeboot`; required), its SHA-256 before anything is erased and after the write; the new updater's trust marker must name the key that signed the statement | `RELEASE_KEYS` of the running hub image | every hub update |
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

Updaters never update themselves: one built with {*current*, *next*}
keeps verifying releases signed with *next* (good) but will not verify one
signed with *next2*. Before signing with *next2*, its users replace the
updater: a hub after 0.7.1 installs the updater of R+1 (keys {*next*,
*next2*}, its statement signed with *next*, which the hub of R trusts)
online, Settings › Firmware › Upload firmware file with its
`zrh-safeboot-…` file ([safeboot.md](safeboot.md#updating-the-updater)); older hubs need a USB
reflash. The hub shows that state (`trust.updater: other_keys`, below).
Keep rotations rare and announce them in the CHANGELOG.

## Revocation (a key is compromised)

There is no online revocation list: every check is offline. Revoking a key
means removing it as an anchor:

1. stop using it (delete the environment secret), rotate to *next* as above
   and remove the compromised key from `keys/` in both repositories and from
   Home Assistant's `release_keys.py` at once;
2. new hub images, the integration and the web flasher stop trusting it
   with their next update;
3. **updaters in the field keep trusting it** until replaced: tell users
   (release notes, a security advisory) to install the updater of a
   release without it (online through a hub after 0.7.1, else over USB).
   An attacker with the key must also serve the release from the official
   repository's download URLs, which needs the GitHub account.

A persisted "seen the next key, refuse the old one" ratchet in the updater
would close the gap without a reflash, but the updater deliberately never
writes NVS; it is a possible follow-up, not implemented.

## Rollback (an old signed release served as the newest)

A signature says the release key made a release, not that it is the
newest: someone who can change the repository's releases (but has no key)
can mark an old, validly signed release as GitHub's *latest* again, or
publish its manifest and signature anew. Every consumer that picks the
newest release itself therefore refuses one older than what it has:

- **the updater** (`zrh-safeboot` 0.2.0 on): on the newest-release path
  (no tag: the hub's `firmware/safeboot {for: online}` without `tag`, the
  updater page's install without `?tag=`) it refuses a release older than
  the version that asked (the request's `from`), the last good release and
  the installed app (a valid image), before anything is written
  (`hub_update::release::Spec::floor`, `older_than`: `rollback refused`).
  The same version installs (a repair). A release asked for **by its tag**
  is not held to them: a downgrade stays possible, as an explicit choice of
  someone with the API token (and the updater's "last good" reinstall names
  its tag);
- **the hub's web UI and Home Assistant** offer only a release newer than
  the running one, and pass its tag;
- **the web flasher** installs what the user picks, showing version and
  date.

Limits: signatures do not expire and there is no freshness proof, so a
consumer without a floor (an explicit tag, a USB install, a local upload,
an updater on a fresh unit with nothing installed) takes an old signed
release; a floor is only what the unit has seen (a unit that never ran a
newer release can still be given an older one). Old releases with a known
hole stay installable by tag; a rotation (above) is the only way to make a
whole generation of signatures untrusted.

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

Every updater built before the release keys were committed was built
without a key: it installs every release **`unchecked`** and never
replaces itself (the updater only writes the app slot). An application
update alone does not give it an anchor; a hub after 0.7.1 replaces it
online (below). The keyless updaters:

| `zrh-safeboot` | From | Boards (release assets) |
|---|---|---|
| 0.1.0 | hub 0.5.0 | Thread BR board S3, 4 MB and 8 MB (`zrh-safeboot-0.1.0-4mb.bin`, `-8mb.bin`) |
| 0.1.1 | hub 0.6.0 | Thread BR board S3, 4 MB and 8 MB; HMG-01 Plus (`-lite.bin`); Zigbee Bridge Pro (`-zbbp.bin`) |
| 0.1.2 | builds from main after 0.6.0 (CI artifacts, local builds; no release) | any of the above, the AVATTO GW90-TI (`-gw90`) and the SONOFF ZBBridge-PR2 (`-pr2`) |

The first signed release (`zrh-safeboot` 0.2.0, with the keys of
`9f5af66f6b888699` and `67bc87d9f9844409`) is the first keyed updater. A
GW90-TI, ZBBridge-PR2 or ZB-GW03 first installed from that release (their
first release) is keyed already. Every unit installed before needs its
updater replaced once by the signed release's:

- **online, through the hub** (hubs after 0.7.1): update the hub first
  (through the keyless updater: online `unchecked`, or the app file as an
  upload), then Settings › Firmware › Upload firmware file with the
  release's `zrh-safeboot-…` file (from the release page).
  The hub checks the updater file's statement with its own release keys
  and rewrites `factory`; nothing else changes
  ([safeboot.md](safeboot.md#updating-the-updater));
- **over USB** (any hub, the table below); it keeps `nvs` and `hubdata`
  (settings, network, devices), and the app slot is untouched:

| Board | Updater file | How (USB) |
|---|---|---|
| Thread BR board, S3, 4 MB | `zrh-safeboot-<v>-4mb.bin` at `0x10000` | the web flasher's **Update** (not Erase) of the signed release (writes bootloader, table, otadata, updater and app), or `esptool --chip esp32s3 -p <PORT> write-flash 0x10000 zrh-safeboot-<v>-4mb.bin` |
| Thread BR board, S3, 8 MB | `zrh-safeboot-<v>-8mb.bin` at `0x20000` | the web flasher's **Update**, or `esptool --chip esp32s3 -p <PORT> write-flash 0x20000 zrh-safeboot-<v>-8mb.bin` |
| HMG-01 Plus (lite) | `zrh-safeboot-<v>-lite.bin` at `0x10000` | `esptool --chip esp32 -p <PORT> write-flash 0x10000 zrh-safeboot-<v>-lite.bin` (the web flasher's lite install erases everything) |
| Zigbee Bridge Pro | `zrh-safeboot-<v>-zbbp.bin` at `0x10000` | `esptool --chip esp32 -p <PORT> write-flash 0x10000 zrh-safeboot-<v>-zbbp.bin` through the header's adapter ([zbbridge-pro.md](zbbridge-pro.md)) |
| AVATTO GW90-TI (a 0.1.2 build only) | `zrh-safeboot-<v>-gw90.bin` at `0x10000` | `esptool --chip esp32 -p <PORT> write-flash 0x10000 zrh-safeboot-<v>-gw90.bin` (the web flasher's install erases everything) |
| SONOFF ZBBridge-PR2 (a 0.1.2 build only) | `zrh-safeboot-<v>-pr2.bin` at `0x10000` | `esptool --chip esp32s3 -p <PORT> write-flash 0x10000 zrh-safeboot-<v>-pr2.bin` (the web flasher's install erases everything) |
| Dongle Max, SLZB-06 (A/B slots, no updater) | — | nothing: the hub application checks statements itself after an ordinary update |

Until it is replaced a keyless updater keeps working: online installs are
`unchecked` (SHA-256 against a manifest nobody vouched for), uploads
`unauthenticated`.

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
no marker at all, as in 0.1.x, or one without keys), `other_keys` (keys,
none of this image's: a rotation it predates), `unknown` (API 1.14: the
updater is being installed or broken, [safeboot.md](safeboot.md#updating-the-updater);
its marker cannot be read now: install the updater again, no reflash).
API 1.14 `note`: what that asks for, in words (not with `keyed`). The hub's
web UI shows the note next to the updater's version; Home Assistant raises a repair issue with
the commands above; the updater's own page says so too. Uploads (local or
through Home Assistant) keep working on every updater, keyed or not.

## Releases from before signing

Every release up to hub 0.6.0 and NCP 0.1.8 is unsigned (no
`release-manifest.json.sig`, no `image-signatures.json`). Once a consumer
has the keys:

- a **keyed updater** (0.2.0 and later) refuses them online, including
  its own "last good" reinstall: a hub whose last good release is 0.6.0
  and whose next release never confirms itself waits in the updater for an
  upload (the 0.6.0 app file, `unauthenticated`) or USB, until a signed
  release has confirmed itself once;
- the **hub application** takes their files as uploads without a
  statement: `authenticity: unauthenticated`;
- **Home Assistant** with `RELEASE_KEYS` does not offer them (`unsigned`):
  release the integration with keys only after signed `hub-v…` and
  `ncp-v…` releases exist, or it offers no update at all;
- the **web flasher** lists them marked `unsigned` and still installs them
  over USB (only its own SHA-256 list vouches for them); it recommends the
  newest signed stable release once there is one.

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

### Done (2026-12-05 to 2026-12-07)

- [x] **Release keys generated** (Ed25519, current and next) on the
  maintainer's machine, outside the repositories:
  current `9f5af66f6b888699`, next `67bc87d9f9844409`.
- [x] **Protected environments** `release-signing` in faronov/zigbee-rs-hub
  and faronov/zigbee-rs: required reviewer faronov, deployment policy tags
  `hub-v*` / `ncp-v*` only (the `sign` jobs use exactly this environment
  and refuse to run if it has no required reviewer).
- [x] **Environment secrets** (none at repository level):
  `RELEASE_MANIFEST_SIGNING_KEY` (the current key) in both repositories,
  `NCP_FW_SIGNING_KEY` (the rotated ECDSA P-256 key, faronov/zigbee-rs#66)
  in faronov/zigbee-rs.
- [x] **Public keys committed** (public halves only):
  `keys/release-manifest-ed25519.pub.pem` and `-2.pub.pem` here (every
  image and updater: S3 4 MB and 8 MB, lite, Zigbee Bridge Pro, GW90-TI,
  ZBBridge-PR2) and in faronov/zigbee-rs `keys/` (the web flasher,
  `ncp-release.yml`'s verification); the two hex strings in
  faronov/ha-zigbee-rs-hub `release_keys.py` (current first).

### Still to do (the maintainer)

1. **Encrypted offline backups of the private keys**, in two places kept
   apart (a password manager's secure note or attachment, and a USB
   stick), and a test restore; then remove the unencrypted files:

   ```sh
   cd ~/zigbee-rs-release-keys
   openssl pkey -in release-current.pem -aes256 -out release-current.enc.pem
   openssl pkey -in release-next.pem    -aes256 -out release-next.enc.pem
   openssl pkey -in ncp-fw-p256.pem     -aes256 -out ncp-fw-p256.enc.pem
   for f in release-current release-next ncp-fw-p256; do openssl pkey -in $f.enc.pem -noout && echo "$f ok"; done
   rm -P release-current.pem release-next.pem ncp-fw-p256.pem   # macOS; shred -u on Linux
   ```

   OpenSSL 3 (macOS's `/usr/bin/openssl` is LibreSSL, without Ed25519).
   Without a backup a lost current key means signing with the next one
   and rotating; both lost means every keyed updater needs a local upload
   or USB again (above).
2. **The first signed releases, in this order:**
   1. merge faronov/zigbee-rs's release-signing PR; tag the next
      `ncp-v…`; approve its `sign` job (environment `release-signing`);
      check the release has `release-manifest.json.sig` (its `key_id`
      `9f5af66f6b888699`), `image-signatures.json` and signed `FW_*`
      files, and its notes say **Signed**. Done for the pre-release
      `ncp-v0.1.9-rc.1` (2026-12-10: all of the above); the stable
      `ncp-v0.1.9` is still to come;
   2. merge this repository's; tag `hub-v0.7.0`; approve `sign`; check
      `release-manifest.json.sig` names `9f5af66f6b888699`, the notes say
      **Signed** and the passport says "release key" for every updater
      (`release-images.py` refuses an updater whose trust marker is not
      `keys/`); then set `updater_key_since` in
      `tools/passport-evidence.json` to that version;
   3. release the Home Assistant integration with `RELEASE_KEYS` only
      after both: with keys it offers no unsigned release.
3. **Replace the keyless updaters in the field** once with the signed
   release's (online through a hub after 0.7.1, else over USB; the tables
   above): Thread BR board S3 4 MB / 8 MB
   (updaters 0.1.0 and 0.1.1), HMG-01 Plus and Zigbee Bridge Pro (0.1.1),
   and any GW90-TI, ZBBridge-PR2 or other unit running a 0.1.2 build from
   main. `firmware/status` `trust.updater` then says `keyed` and Home
   Assistant's repair issue goes. The Dongle Max and SLZB-06 need nothing.

A production tag (`hub-vX.Y.Z`, `-rc.N`) without the committed key, or a
`sign` job without the environment secret, fails; a `-dev.N` tag still
publishes an unsigned development build.

### How the keys were made (for the next rotation)

Run on a trusted machine, outside the repositories and outside any synced
folder. Nothing here is ever committed except the `*.pub.pem` files and the
hex anchors. The agents and CI never see the private keys.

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

**2. Back up the private keys** (above, "Still to do").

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

**5. Commit the public keys**: the `*.pub.pem` files into `keys/` here
and in faronov/zigbee-rs, the hex strings (`--pubkey-hex`, current first)
into faronov/ha-zigbee-rs-hub `custom_components/zigbee_rs_hub/release_keys.py`
`RELEASE_KEYS`. A rotation changes all three at once (above, "Rotation").
