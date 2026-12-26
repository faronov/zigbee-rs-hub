**English** | [Русский](safeboot.ru.md)

# Safeboot: the S3 hub's updater

The Thread BR board's ESP32-S3 has one app slot for the hub. Its update
path is a second, small firmware in `factory`: **safeboot**
(`firmware/safeboot`, `zrh-safeboot`), as in Tasmota. The hub never
writes its own slot; it asks the updater, which installs the new image and
boots it on trial. The bootloader returns to the updater when a new image
never confirms itself.

The lite edition's classic ESP32 (HamGeek HMG-01 Plus, `zrh-lite`,
`zrh-lite-znp`; also the Zigbee Bridge Pro, the AVATTO GW90-TI and the
eWeLink ZB-GW03) uses the same updater and handoff on its own table
([The classic ESP32](#the-classic-esp32-lite-edition)); so does the
ZBBridge-PR2's S3 on a 16 MB table. The 16 MB gateways
(Dongle Max, SLZB-06) keep their A/B slots and update themselves
(`firmware/*`, docs/device-support.md 14.12). The S3 boards with the 0.4.x
tables (one `factory` app) update over USB only, until they move to this
layout (Migration below).

## Layouts

Two tables, `firmware/hub/partitions-4mb.csv` and `partitions-8mb.csv`
(`hub_core::layout`: `Layout::Safeboot4`, `Layout::Safeboot8`). The hub
checks the table against the flash size at boot; a table of the other size
is a fatal configuration error.

### 4 MB (N4R8, N4R2: the Thread BR board people have)

| Partition | Offset | Size | Contents |
|---|---|---|---|
| bootloader | 0x0 | 32 KiB | ESP-IDF 2nd stage bootloader with app rollback |
| partition table | 0x8000 | 4 KiB | |
| `nvs` | 0x9000 | 20 KiB | hub settings (`hub`), the handoff (`sb`) |
| `otadata` | 0xE000 | 8 KiB | which slot boots, the trial state |
| `safeboot` (factory) | 0x10000 | 832 KiB | the updater |
| `app` (ota_0) | 0xE0000 | 2 944 KiB | the hub |
| `hubdata` | 0x3C0000 | 256 KiB | journal 128, catalog state 8, manifest 24, fetched definitions 64, scratch 32 |

What the 4 MB layout leaves out, to fit the updater:

- **No core dump partition**, and no core dump writer in the 4 MB images
  (`firmware/hub/sdkconfig.4mb`, about 15 KB of flash and 3 KB of
  internal RAM; their build marker says `coredump=none`, which
  `tools/release-images.py` checks against the table). A crash keeps its
  RTC record (reason, backtrace, the log before the crash:
  docs/crash-reports.md); `hub/crash/coredump` answers `not_found` and the
  web UI says the board has no core dump.
- **No TLS in the hub.** The image is built with `mqtt-lite` (MQTT
  without TLS): the web UI and Home Assistant look for releases (the
  Pages mirror's `releases.json`, GitHub's API), the updater does the
  HTTPS download and the signature check. After 0.7.7 the crypto only TLS
  uses is left out too (P-384, SHA-384/512, AES-GCM, ARIA: about 9 KB);
  WPA2 and WPA3 are as before. The updater and the 8 MB images keep it:
  GitHub's certificates need P-384 and SHA-384.
- **The catalog is on demand only.** No converter banks (the curated bank
  is 2 × 576 KiB on 8 MB): definitions are fetched one by one when a
  device needs one, through Home Assistant or the web UI (the hub asks:
  `catalog/missing`, the event `definition_needed`; no TLS in this image),
  with the generic fallback until then. The 8 MB image holds the full
  catalog and downloads it itself (device-support 9.6).
- **`remote-radio` off** (the board has its own H2), as are EZSP and ZNP.
- **Zigbee device OTA for streamed images** (`ota`, about 77 KB): the web
  UI's Updates tab or Home Assistant holds the file and serves it while a
  device downloads; no image store (the 8 MB layout keeps one in
  `hubdata`). In the 4 MB images after 0.5.0.
- **The JSON device records of 0.4.x are not read** after 0.5.0 (no
  `json-migration`, about 60 KB: the room for the OTA server). 0.5.0's
  4 MB images read them and stored them compact at their first registry
  sweep, 30 s after the start. The erase install from 0.4.x brings no such
  record; **to keep a 0.4.x board's devices with
  `tools/flow/s3_relayout.py`, start 0.5.0's app first** and let it run a
  minute with the network up, then update. A record
  still in JSON is kept as it is, never overwritten, and listed in
  `hub/system` (`app.registry_unreadable_keys`, saying why) until the
  device is paired again or a 0.5.0 image converts it. Only device
  records (`dev/`) need the reader: last values (`st/`), kept backups
  (`bkp/`) and every other record of 0.4.x are read by every image. The
  8 MB images and the gateways keep the reader.
- **Rust logs up to Warn** (tbr-hub feature `log-warn`, about 28 KB):
  `hub/logs` and a crash report's log keep the warnings and errors
  (network, channel, NCP and Wi-Fi changes, firmware updates, reboots);
  Info lines (joins, the hub's progress) are compiled out.
- **The journal stays at 128 KiB** (no extension): with compact device
  records that is about 100 devices.

### 8 MB (N8R8, N16R8: build-only)

| Partition | Offset | Size | Contents |
|---|---|---|---|
| `nvs` | 0x9000 | 24 KiB | |
| `otadata` | 0xF000 | 8 KiB | |
| `coredump` | 0x11000 | 60 KiB | ESP-IDF core dump |
| `safeboot` (factory) | 0x20000 | 1 MiB | the updater |
| `app` (ota_0) | 0x120000 | 4 MiB | the hub (all features) |
| `hubdata` | 0x520000 | 2 944 KiB | the gateways' 1 920 KiB map (journal 128, banks 2 × 576, local 128, web 256…), the journal's extension 192 KiB at 0x1B0000, the devices' OTA image store 1 MiB at 0x1E0000 |

The `hubdata` maps are `hub_core::layout::HubdataMap::for_size`; the journal
is always at the start of `hubdata`, so a firmware update keeps the network
and the registry.

## Sizes (0.5.0 candidates)

| Image | Size | Slot | Free |
|---|---|---|---|
| safeboot (S3, one image for 4 MB and 8 MB, quad and octal) | 811 632 B | 851 968 B | 39 KB |
| safeboot (lite: classic ESP32, Ethernet + Wi-Fi) | 860 800 B | 917 504 B | 55 KB |
| hub, 4 MB octal (`zrhp,app,mqtt-lite,log-warn,json-migration`) | 2 909 008 B | 3 014 656 B | 103 KB |
| hub, 4 MB quad / octal after 0.5.0 (`zrhp,app,mqtt-lite,log-warn,ota`, with the setup access point; CI) | 2 937 984 B / 2 939 040 B | 3 014 656 B | 76 672 B / 75 616 B |
| hub, 8 MB octal (all features) | about 3.2 MB | 4 194 304 B | about 1 MB |

The release workflow refuses an image larger than its slot.

## Flow

```
hub (ota_0)                       updater (factory)
-----------                       -----------------
firmware/safeboot {for}  ──NVS sb/req──▶  plan: install / upload / reinstall / idle
esp_ota_set_boot_partition(factory)       Wi-Fi with the hub's settings, page on :80
restart                                   write ota_0, check, select it (trial)
                                          restart
boot on trial  ◀──────────────────────────
health checks for 60 s, then confirm, sb/good = this version
clear sb/req, sb/last = outcome
```

1. **The hub asks.** `firmware/safeboot {"for": "upload" | "online" |
   "idle", "tag"?}` (API, web UI, Home Assistant; console `hub safeboot`)
   stores the request in NVS (`sb/req`, `v1;k=v…`: kind, tag, board, the
   expected size and SHA-256 if known, the version asking), selects
   `factory` (which erases `otadata`) and restarts after its reply. The
   reply says how long the hub is away (`offline_s`: 90). The restart's
   thread starts first (`zrh_espapp::safeboot::hand_over`,
   `hub_update::handoff::hand_over`): when it cannot (no stack free on a
   fragmented heap) nothing is stored or selected and the request fails
   (`failed`); a select that fails is undone. Otadata never points at the
   updater while the hub keeps running.
2. **The updater starts** (about 3 s), takes the USB PHY back from the
   hub's TinyUSB (the routing bits survive a software reset), reads the
   hub's NVS **read only** (Wi-Fi, the API token, the request, the last good
   release) and joins the Wi-Fi (an open access point `zrh-safeboot-XXXX`
   at 192.168.4.1 when it has no settings or no address within 45 s). Its
   plan (`hub_update::handoff::plan`):
   - an **online** request: the release from GitHub (below);
   - an **upload** request: wait for an image (`POST /upload`, or the USB
     console);
   - the app slot holds an image that **never confirmed itself**: the last
     good release (`sb/good`) is installed after 2 minutes unless a client
     acts first;
   - no request: wait; with a valid hub image, boot it again after 10
     minutes without a client (the idle exit, under Recovery).
3. **It installs.** Every image is checked as it arrives
   (`hub_update::image`: ESP32-S3, a `tbr-hub` image, the flash size, the
   board's PSRAM build) and as a whole (`esp_ota_end`: segments and the
   appended SHA-256; the expected size and SHA-256), then verified again
   in flash, otadata erased and `ota_0` selected **once** (one entry,
   state `NEW`), and the updater restarts. A write that does not finish
   (the upload or download cut short, or the image refused at its end:
   another PSRAM build, a different SHA-256) erases the slot's first
   sector, so the slot reads empty, also after a reset, and an image that
   failed its checks is never booted. (A second select would write the same sequence number
   into the other otadata sector, and a crash on trial would boot the image
   a second time from it: `hub_update::otadata` models the bootloader.)
4. **The hub boots on trial** and confirms itself after 60 s with its API
   reachable and its app thread answering (`hub/time` through a local
   session; `esp_ota_mark_app_valid_cancel_rollback`), then records
   itself as the last good release (`sb/good`). At boot it clears the
   request and keeps its outcome (`sb/last`, `firmware/status`
   `last_update`). A reset before the confirmation (crash, watchdog, power)
   makes the bootloader mark the image `ABORTED` and start the updater,
   which installs the last good release; the hub then reports that the
   image did not confirm itself. An image that is not healthy within 10
   minutes restarts unconfirmed (a hang that crashes nothing must not keep
   it); so does one whose confirmation fails (tried again every 10 s until
   then) and, at once, one without the memory for the thread that would
   confirm it. A timer armed before the hub starts restarts it half a minute
   after the 10 minutes if that thread is stuck. One that otadata says already failed its trial
   (`ABORTED`/`INVALID`, read from the otadata entries themselves, never
   taken for confirmed) restarts too.

The updater **never writes** NVS, `hubdata`, the bootloader or the
partition table; only `ota_0` and `otadata`. It never writes `factory`
either: the hub installs the updater ([Updating the
updater](#updating-the-updater)).

### Online install

`hub_update::release::check_direct` through the release download URLs only
(no API JSON in RAM): `https://github.com/faronov/zigbee-rs-hub/releases/latest/download/release-manifest.json`
(or `/download/<tag>/…`), its signature `release-manifest.json.sig`, then
the board's app file, streamed into `ota_0` in 4 KiB pieces with its size
and SHA-256 checked. Three attempts a minute apart; the request stays in
NVS, so a reset starts it again.

- **Trust:** the TLS roots GitHub's hosts chain to, and Let's Encrypt's
  next roots (ISRG Root YR and YE) for a chain change in the field
  (`crates/hub-update/certs/`, shared with the hubs' own catalog download; loaded into esp-tls's global CA store; no
  ESP-IDF bundle in the image), and the release
  manifest's Ed25519 signature against `keys/release-manifest-ed25519.pub.pem`
  (compiled in, slot 0, and `-2.pub.pem`, the next key, slot 1;
  [release-signing.md](release-signing.md)). An updater with a key refuses
  an unsigned release, a bad signature and an unknown key; without a key
  releases are `unchecked` and the page says so. **No rollback through
  "newest"** (0.2.0): without a tag it refuses a newest release older than
  the version that asked, the last good one or the installed app; a tag
  asked for may be older (an explicit downgrade;
  [release-signing.md](release-signing.md#rollback-an-old-signed-release-served-as-the-newest)). Production releases are
  signed (a production tag fails without the key); only `-dev.N`
  development builds are unsigned. **An updater never updates itself**:
  the 0.1.x updaters (0.1.0 of hub 0.5.0, 0.1.1 of hub 0.6.0, 0.1.2 of
  builds from main after it) have no key and stay `unchecked` until
  replaced, and the 0.2.0 updaters hold the whole manifest in RAM (below).
  A hub after 0.7.1 replaces its updater online with the signed release's
  ([Updating the updater](#updating-the-updater)); on older hubs the way
  is a USB reflash from a signed release (the S3's web flasher Update, or
  esptool at the `factory` offset, which keep `nvs` and `hubdata`;
  [release-signing.md](release-signing.md#hubs-installed-before-signing-keyless-updaters)). The updater names
  its keys in a **trust marker** (ESP-IDF's custom app description, right
  after `esp_app_desc_t`, `hub_update::release::TRUST_OFFSET`; `GET
  /status` `keys`); the hub reads it from `factory` and reports
  `firmware/status` `trust` (`updater`: `keyed`, `keyless`,
  `other_keys`), which the web UI and Home Assistant show.
- **Uploads are local**: `POST /upload` and the USB console take any image
  for this board (the API token or physical access authorizes them);
  `/status` says `signature: unauthenticated` for them. That is the
  offline and recovery path, kept on every updater.
- **Size:** the manifest is read up to 256 KiB, the signature 4 KiB. From
  0.2.1 nothing of the manifest is held: it streams through the board's
  entry and the signature check, and each request logs the heap (`GET
  <file>: heap … free, largest block …`). The
  updaters up to 0.2.0 hold the whole manifest in RAM, in a buffer that
  doubles from 4 KiB: on the classic ESP32 (no PSRAM) a signed manifest
  over 64 KiB restarts them, so releases keep it within 32 KiB
  ([release-signing.md](release-signing.md#what-is-signed); below).

### Hub 0.7.0 and the classic ESP32's updaters

Hub 0.7.0's `release-manifest.json` is 83 601 bytes (0.6.0's: 55 164). The
updaters on the classic ESP32 (the lite edition's boards: the AVATTO
GW90-TI, the eWeLink ZB-GW03, the SONOFF Zigbee Bridge Pro, the HMG-01
Plus; zrh-safeboot 0.1.2 and 0.2.0, keyed or not) read the manifest into
one buffer that doubles from 4 KiB as the download arrives. Past 64 KiB
it asks for a 128 KiB block; that chip's largest free block is 110 592 B
before the download starts (measured on a lab unit: 47 104 B once the
buffer holds 64 KiB), so the allocation fails and the updater restarts
before it has written anything. After three such starts it boots the hub
it found, which reports "the updater did not install hub-v0.7.0 (running
0.6.0)" and runs a trial. The S3's updaters have more internal RAM (the
Thread BR board's installed 0.7.0 online), and the Dongle Max updates
itself (A/B) without an updater. Nothing is lost: the hub,
its settings and its data stay as they were.

From 0.7.1 the signed manifest is small (about 12 KB; the rest is in
`release-manifest-full.json`), so these updaters install 0.7.1 and later
releases online again. Updaters from 0.2.1 on read the manifest as it
streams (`hub_update::release::ManifestScan` keeps the board's entry only;
the Ed25519 signature is checked as the bytes arrive), so its size no
longer matters to them: 0.2.1 installed hub-v0.7.0 online on the same lab
unit, its largest free block staying at 110 592 B through the manifest
and the 2.8 MB app.

**To go to 0.7.0 before that** (an upload, which every updater takes,
keyed or not, without a signature; it is labelled `unauthenticated`):

1. Download the board's app file of the hub-v0.7.0 release: AVATTO
   GW90-TI `zrh-gw90-0.7.0-app.bin`, eWeLink ZB-GW03
   `zrh-gw03-0.7.0-app.bin`, SONOFF Zigbee Bridge Pro
   `zrh-zbbp-0.7.0-app.bin`, HMG-01 Plus `zrh-lite-0.7.0-app.bin` or
   `zrh-lite-znp-0.7.0-app.bin` (the one its Settings › Firmware names);
   check it against the release's `SHA256SUMS`. A `…-full.bin` works too
   (the page uploads only its app).
2. In the hub's web UI, Settings › Firmware: choose the file and press
   Upload. The hub restarts into its updater, the page uploads the file to
   it (about a minute) and follows it until the hub is back on 0.7.0,
   which confirms itself after a minute of healthy run.
3. Without the web UI: `firmware/safeboot {"for": "upload"}` through the
   API, then `curl -X POST --data-binary @zrh-gw90-0.7.0-app.bin -H
   "Authorization: Bearer $TOKEN" http://<hub>/upload` once
   `http://<hub>/status` answers `"mode":"safeboot"`.

Run on a lab classic ESP32 with the GW90-TI's 0.6.0 hub and keyed updater
0.2.0: the online install of hub-v0.7.0 restarted the updater three times;
the upload of `zrh-gw90-0.7.0-app.bin` installed it, and 0.7.0 confirmed
itself. A board on 0.5.0's interim table (no updater) still needs its one
USB install of a release with the updater
([hmg01-plus.md](hmg01-plus.md#from-050s-interim-table)).

### Updating the updater

Hubs after 0.7.1 install their updater themselves, online, so a board
installed with an old one (0.1.x without keys, 0.2.0 that holds the
manifest in RAM) moves to the current one without a USB cable
(`hub_update::factory`, `zrh_espapp::safeboot`). The updater never
rewrites itself; the hub does, from its own confirmed slot.

**Design:**

1. **Who:** only the running hub, from `ota_0`, confirmed (not on trial,
   no failed trial: `firmware/status` `trial` `confirmed`), with no other
   update under way. The updater never writes `factory`.
2. **What:** the updater file of a signed release for exactly this board.
   Its release statement (the release's `image-signatures.json`, role
   `safeboot`; the board id of `firmware/status` `board`,
   faronov/zigbee-rs-hub, a `hub-v*` tag, size and SHA-256) must verify
   with a release key of the running hub image (`trust.release_keys`); a
   hub image without keys installs no updater. The image: an ESP
   application for this chip whose version is `zrh-safeboot-<v>` (the
   statement's file name starts with it), at most the size of `factory`.
3. **Trust:** the new updater's trust marker names keys, among them the
   key that signed its statement: it checks releases with a key the hub
   vouched for it with. A keyless updater, or one with other keys only, is
   refused. `keyless` → `keyed` is thus allowed, `keyed` → `keyless` never;
   a move to other keys (a rotation) only with keys the running hub
   already trusts.
4. **No downgrade:** an updater older than the installed one is refused;
   the same version installs again (a repair). A broken updater's floor is
   the version its unfinished install replaced (none when nothing readable
   was there before), never what a torn head shows; nor does
   `firmware/status` report a version (`safeboot`) while the updater is
   broken or being written.
5. **Checked before anything is erased:** the client sends the file twice.
   The first pass (`verify`) only hashes it against the statement and
   keeps an 8-byte digest of every 4 KiB chunk; nothing is written. The
   second pass (`write`) must send the same chunks, each compared with the
   first pass's before it is written. No image buffer in RAM (the classic
   ESP32's largest free block is about 100 KB): 4 KiB for the first sector
   and 10 bytes a chunk. (The boards with an OTA image store could keep a
   staged copy instead; one way for every board is simpler.)
6. **Written so that a cut cannot leave a wrong updater:** a record goes
   into NVS first (`sb/j0` or `sb/j1`: version, release, the version
   before, size, SHA-256, a generation; each new record in the key not
   holding the newest, the newest by serial-number comparison across the
   wrap, so a cut while a repair writes its record leaves the one before;
   nothing is recorded, and nothing erased, while a key does not read),
   then the first sector of `factory` is erased (the partition
   holds no valid image from here on), the rest is written in order, the
   first sector last; then the whole updater is read back and hashed
   against the statement, and the records removed (the older key first,
   whether or not it reads; the newest only once that went).
7. **Power-loss tolerant:** `otadata`, the bootloader (0x1000) and the
   partition table are never written: the bootloader keeps booting the hub
   (`ota_0`, confirmed) whatever happens to `factory`. At every boot the
   whole updater image is verified as the bootloader would (this chip's id
   and revision range, its segments' lengths and page alignment, the
   checksum and the appended SHA-256, well under a second): whole, it is
   healthy and any record left goes (an install counts as done only when
   the image is its file, size and SHA-256); otherwise it is **broken**
   (`firmware/status` `updater.state`), its head alone never passes. A
   read error leaves it unverified, reported `broken` until a repair
   verifies it again first (its version then the floor). The
   records only say which install did not finish and give a repair's
   floor; when they cannot be read at boot they are read again before a
   repair, and while they still cannot be read no repair starts (nothing
   is erased). A key that stays unreadable is not repaired online: restart
   the hub first; if it persists, recovery needs USB (erase NVS, or flash
   the board with the web flasher). Records of unreleased development
   builds (under `sb/upd`, `sb/upd2`) are ignored and erased.
8. **While broken or being written nothing starts the updater:**
   `firmware/safeboot` (the hub's app updates) answers `updater_broken`,
   and the quick resets restart the hub instead of booting it (and are not
   counted: no NVS write at every boot). A crash loop neither boots it nor
   stays in the S3 bridge's USB-only safe mode for good: after the usual
   3 restarts it waits with nothing started that crashed (the S3: its USB
   on USB-Serial-JTAG for esptool and the console; the classic ESP32: its
   ROM loader over the UART), 10 minutes, twice as long each time up to 4
   hours, then starts the hub again, whose API can install the updater
   between its crashes (`hub_update::handoff::after_crash`; a healthy run
   or a whole updater ends the waits). The hub runs on. `firmware/status` `trust.updater`
   says `unknown` meanwhile (the marker in the partition's head may be
   erased), not `keyless`. It cannot fetch the file itself (most of
   these images have no TLS), so the install is started again by a client
   (the web UI, Home Assistant), which still has the file.
9. **Explicit:** a user's action only (the web UI's Settings › Firmware ›
   Upload firmware file with the release's updater file, after a
   warning; or the API).
   The hub never starts an install by itself.

**API** (API 1.14; `firmware/status` `updater`: `state` `ok`,
`installing` or `broken`, `message`, `install` {`pass`, `done`, `total`,
`version`, `release`, `keys`}, `chunk`, `passes`, `factory_size`):

| Request | Fields | Result |
|---|---|---|
| `firmware/updater/begin` | `size`, `release` {`statement`, `signature`} (required), `sha256` (optional) | `install` (its id), `chunk` (4096), `pass` `verify`, `release`, `key_id`, `current` |
| `firmware/updater/chunk` | `install`, `offset`, `data` (base64; in order, 4096 B each but the last, the second pass the same chunks) | `done`, `pass` |
| `firmware/updater/end` | `install` | first pass: `pass` `write`, `verified` (send the file again); second: `installed`, `authenticity` `verified`, `release`, `key_id` |
| `firmware/updater/abort` | `install` | `state` (`broken` if the second pass had begun) |

One install at a time: `begin` while another client's install runs is
`busy`, and `chunk`, `end` and `abort` with another `install` id are
refused, so one browser tab never cancels another's; ids start from a
random number at every boot, so a client's id from before a restart names
nothing after it. An install idle for two minutes is dropped before
anything else is done with it (a late chunk or `end` does not revive it;
broken, if its second pass had begun) and gives the update lock back:
every taker of the lock (the NCP updaters, the app's tick) expires such an
install first, and only a lock its own install held is given back (never
one taken for a `begin` still under way). Every hand-over to the updater
at run time (`firmware/safeboot`, the consoles' `safeboot` and `hub
safeboot`) takes the same lock until the restart, and only a free one (a
second hand-over is refused, never frees the first's), so none starts
during an install; and the second pass writes nothing while the next boot is not
the hub's slot. Errors: `verification_failed` (statement, key, board, role,
SHA-256, a chunk other than the first pass's), `unsupported` (another
chip, not an updater, keyless, a downgrade, not the safeboot layout, an
unconfirmed hub or one without keys), `busy` (on trial, another update),
`failed` (flash, NVS, the read-back).

The web UI (Settings › Firmware › Upload firmware file) installs a file
named `zrh-safeboot-…` this way: the user downloads the board's updater
from the release page (GitHub's assets let no page download them) and
chooses it there; the page takes the statement of the board's updater
file of that size from the flasher mirror's `releases.json` (none: the hub
refuses the install) and sends the file twice, showing each pass's
progress. A chunk or `end` the hub refuses ends the install on the hub;
the page sends no `abort` (an install whose client is gone ends after
2 minutes). `firmware/status` `trust.note` says in words what the
updater's state asks for (`keyless`, `other_keys`, `installing`,
`broken`; none when `keyed`), shown next to the updater's version.

### Upload

- **HTTP:** `POST http://<hub>/upload` with the image as the body,
  `Authorization: Bearer <API token>` (or `X-Token`), optional
  `X-Image-Sha256: <hex>`. The web UI's firmware card and Home Assistant
  use it; with curl:

  ```sh
  curl -X POST --data-binary @zigbee-rs-hub-thread-br-s3-hub-4mb-opi-app.bin \
       -H "Authorization: Bearer $TOKEN" http://192.168.1.50/upload
  ```

- **USB console** (USB-Serial-JTAG, physical access is the authorization):
  `tools/safeboot-upload.py PORT IMAGE` (`UPLOAD <size> [sha256]`, `READY`,
  the image, `OK <version>` or `ERR <reason>`).

### HTTP API (port 80)

| Request | Token | What |
|---|---|---|
| `GET /` | no | the updater's page (state, progress, upload, install, boot) |
| `GET /status` | no | JSON: `mode` = `safeboot`, `safeboot` (version), `keys` (the ids of its release keys; empty: keyless), `board`, `app` {`version`, `state`: `valid`, `trial`, `not_confirmed`, `empty`}, `request`, `good`, `plan`, `state` (`idle`, `waiting`, `checking`, `retrying`: an attempt failed and the next starts in a minute, an upload or a boot may take over; `writing`, `rebooting`, `failed`), `message`, `done`/`total` (bytes), `release`, `signature`, `network`, `online` (false: no TLS root loaded, online install unavailable, the page says so and `POST /install` answers 503; uploads work), `failed_runs` (`sb/fails`), `idle_exit_s` (null when it will not boot the hub; longer after failed runs), `uptime_s` |
| `POST /upload` | yes | an image (above) |
| `POST /install[?tag=hub-v…]` | yes | the release from GitHub (default: the request's tag, else the newest) |
| `POST /boot` | yes | boot the hub (its slot must hold a valid image) |

A client tells the updater from the hub by `GET /status` (the hub has no
such path; the updater's answer has `"mode": "safeboot"`).

## Recovery

- **Crash loop:** a fourth crash in a row (the hub restarts itself after
  three) boots the updater instead of the bridge's safe mode.
- **Quick resets:** 6 resets in a row each within 10 s of boot (the RST
  button, a power cycle) boot the updater. Crashes and restarts by the
  software do not count; a watchdog reset that left no crash record does.
- **Neither while the updater is broken** (an install of it did not
  finish) **or being written:** after 3 restarts a crash loop waits (10
  minutes, doubling to 4 hours; the S3 with its USB on USB-Serial-JTAG,
  for esptool), then starts the hub again, whose API between its crashes
  can install the updater; installing the updater again ends it ([Updating the
  updater](#updating-the-updater)).
- **An image that never confirms:** the bootloader starts the updater,
  which installs the last good release after 2 minutes. An image that has
  not confirmed itself within 10 minutes of its trial restarts unconfirmed.
- **The updater's own idle exit** (`hub_update::handoff::idle_exit`): no
  client for 10 minutes and the slot still holds the image it found at
  its start: it boots the hub again. A slot that a write touched (cut
  short or refused) is never booted from here; once per start the updater
  installs the last good release instead (when it knows one and has its
  TLS roots), otherwise it waits for an upload or an install. A select
  that fails (the image does not verify) is not tried again, and
  otadata is only erased after the image verified.
- **An image whose runs keep failing** (it fails every trial, the last
  good release too, or no reinstall can run; a crash loop): the hub counts
  its failed runs in NVS (`sb/fails`: one more when a trial starts, when a
  failed trial restarts and when a crash loop sends it to the updater;
  cleared once it runs healthy, quick resets not counted). The updater
  reads it and waits longer before its idle exit boots such an image:
  10 minutes for one, doubled for each further one, at most 4 hours
  (`handoff::idle_exit_after_s`). Every select erases otadata: an image
  failing every trial is then selected some 6 times a day, not 70 to 140.
- **USB:** the web flasher (erase install) or esptool on the USB port; the
  updater keeps the USB on USB-Serial-JTAG, so esptool and hwlab reach it.

## Power loss

| Cut during | After power returns |
|---|---|
| the hub's request (NVS write) | the old request or none: the hub, or the updater with its plan |
| the download/upload into `ota_0` | the updater again (`otadata` still erased): the slot holds no valid image; the online request starts again, an upload is sent again (without a request: the last good release after 2 minutes) |
| `esp_ota_end` / selecting `ota_0` | the slot checks whole or not at all; `otadata` written by sectors with a sequence number and a CRC |
| the new image's trial | the bootloader marks it `ABORTED`: the updater, which reinstalls the last good release |
| the hub's install of the updater (`factory` written) | the hub again (`otadata` never changed): the record in NVS says whether the updater read back whole; if not it is `broken`, app updates are refused and nothing boots it until its install runs again |

`hubdata` and NVS are never touched by the updater, so the network and the
registry survive any of these; the hub's install of the updater writes
`factory` and its record in NVS only.

## Home Assistant and the web UI

- `firmware/status` (`method: safeboot`) gives the running version, the
  updater's version, the trial state, the last good release, the last
  update's outcome and `offline_s`; from API 1.14 also `updater` (its
  state and its install).
- The updater itself: Settings › Firmware shows its version and what its
  trust or state asks for (`trust.note`); Upload firmware file with the
  release's `zrh-safeboot-…` file runs `firmware/updater/*`
  ([Updating the updater](#updating-the-updater)).
- An install: `firmware/safeboot {"for": "upload"}`, then (after the hub
  is gone) `POST /upload` to the same address once `GET /status` answers
  with `mode: safeboot`; or `{"for": "online", "tag": …}` and only wait.
  Expect the hub away for 30–90 s (online installs take longer on slow
  links); the updater's page shows the progress.
- The hub has no release check of its own (none of the S3 images; a
  daily in-app check on the 8 MB image is a follow-up): the web UI reads
  `https://faronov.github.io/zigbee-rs/flasher/releases.json` (CORS open)
  and Home Assistant GitHub's releases, and both offer the newer `hub-v*`
  for the board id of `firmware/status`.

## Migration from 0.4.x

The 0.4.x 4 MB table (one `factory` app 2 944 KiB, `hubdata` 1 MiB at
0x300000, `coredump`) has no room for the updater: install 0.5.0 with the
**web flasher's erase install** (or esptool `write-flash` of the full
image after `erase-flash`). The network, devices, Wi-Fi settings and the
API token are lost with the erase: back up the network first (Settings ›
Backup) and restore it after, then pair again or restore the registry
from the backup.

To keep everything instead, `tools/flow/s3_relayout.py BACKUP.bin OUT/`
makes, from a full flash backup of the 0.4.x board, an `nvs.bin` with the
hub's namespace (Wi-Fi, token, mode, MQTT, radio) and a `hubdata.bin` with
the journal, the catalog state/manifest and the fetched definitions at
their new offsets; write them with the 0.5.0 parts (used on the lab board).

**A 4 MB board left on the 0.4.x table** (a 0.5.x 4 MB app written over
it, `hubdata` still 1 MiB with 2 × 256 KiB bank slots) may run its
devices from an installed bank. The 4 MB images after 0.5.0 have no bank
code (hub-app feature `catalog-full` off, device-support 9.6): they ignore
that bank, which stays in flash unused, and its devices resolve generic
until their definitions are fetched again. Before updating such a board,
switch its catalog to on demand on the firmware it runs
(`catalog/mode/set` `on_demand`, Catalog › Mode): the definitions the
devices use are copied from the bank into the local area (refused with
`no_space`, nothing changed, if they do not fit) and keep working after
the update. Otherwise the devices stay generic until their shards are
fetched: Home Assistant does it on its own (`catalog/missing`); the web UI
does it on Catalog › Fetch missing definitions, from a browser with
Internet access (no TLS in these images). The relayout above has no bank
to lose: the safeboot table has no bank slots.

## Building

```sh
tools/build-hub-firmware.sh --layout safeboot   # the updater (target-safeboot/)
tools/build-hub-firmware.sh --layout 4mb        # the 4 MB hub
tools/release-images.py …                       # merged images (CI: hub-release.yml)
```

Test builds only: `ZRH_RELEASES_URL` (a releases base instead of
GitHub's, `https://host:port/releases`) and `ZRH_TEST_ROOT` (a DER root
trusted besides GitHub's) point the updater at a local server; releases
never set them.

## The classic ESP32 (lite edition)

The lite edition (HamGeek HMG-01 Plus, `zrh-lite` and `zrh-lite-znp`, 4 MB
classic ESP32 without PSRAM; the lite updater has run on a Zigbee Bridge
Pro's unit, not yet on an HMG-01 Plus, [compatibility.md](compatibility.md))
installs with the same
updater built for `xtensa-esp32-espidf` (`tools/build-hub-firmware.sh
--layout safeboot-lite`; released as `zrh-safeboot-<version>-lite.bin`,
inside the lite images' full flash image) and this table,
`firmware/lite/partitions-safeboot.csv`:

| Partition | Offset | Size |
|---|---|---|
| `nvs` | 0x9000 | 20 KiB |
| `otadata` | 0xE000 | 8 KiB |
| `safeboot` (factory) | 0x10000 | 896 KiB |
| `app` (ota_0) | 0xF0000 | 2 880 KiB |
| `hubdata` | 0x3C0000 | 256 KiB |

(0.5.0's interim table had the app in `factory` at the same 0xF0000 and
no updater. The move writes over USB, without an erase, the bootloader,
the table, `otadata`, the updater and the new app; `nvs` and `hubdata`
stay. The 0.5.0 app, left alone in `ota_0`, has no `firmware/*`:
docs/hmg01-plus.md.)

The hub's side is the S3's (`zrh_espapp::safeboot`); the gateway firmware
gives it its board's facts (`firmware/gateway/src/safeboot.rs`, feature
`safeboot` in `lite`): its NVS (namespace `zrh` for the settings), its
board id (`hmg01-plus`, `hmg01-plus-znp`), the restart. What differs:

- **Health of a trial:** an interface with an address (Ethernet or the
  Wi-Fi station, whichever runs: the lite edition runs one at a time) and
  the app answering `hub/time`; the same minute, the same 10-minute
  deadline, the same `sb/fails`.
- **Crash loop:** the gateway has no bridge safe mode; a fourth crash in a
  row boots the updater (an `esp_timer` ends the streak after 10 minutes
  without a crash).
- **Console:** `safeboot` (UART0 through the CH340C) instead of `hub
  safeboot`; the updater's own console is UART0 too, without an upload
  protocol (no USB-Serial-JTAG on this chip).
- **The bootloader** is the lite build's with app rollback
  (`firmware/lite/sdkconfig.defaults` overrides the gateway's `n`).

In the updater, `firmware/safeboot/src/board/` (one module per board,
chosen by the target) has what differs there: the settings namespace
(`zrh`: `wifi_ssid`, `wifi_pass`, `api_token`), the image rules
(`zrh-lite-`: both lite images, ESP32, 4 MB, no PSRAM marker), the default
board id (`hmg01-plus`; the request's or the last good release's when it
has one), the UART switch (GPIO33 driven as the hub drives it, so its log
reaches the CH340C) and the network: the LAN8720 on the internal EMAC with
the pins of `hub_core::profile::HMG01_PLUS` (PHY address 0, MDC 23, MDIO
18, the PHY's reset GPIO5, pulsed before the EMAC starts and again by
ESP-IDF once the clock runs, the 50 MHz clock out on GPIO17: the first
unit's LAN8720A has no oscillator of its own) and the Wi-Fi station at the same time.

**The SONOFF Zigbee Bridge Pro** (`zrh-zbbp`: the lite edition's ZNP
image with PSRAM support; one tester's unit ran 0.6.0 and its updater
0.1.1, docs/zbbridge-pro.md)
uses the same table with an updater of its own: the feature `board-zbbp`
(`src/board/zbbp.rs`, `tools/build-hub-firmware.sh --layout
safeboot-zbbp`, released as `zrh-safeboot-<version>-zbbp.bin`). It has no
wired network, only the Wi-Fi station (or the updater's own access point
without credentials). It takes `zrh-zbbp-` images only, has the board id
`zbbridge-pro`, and drives no pin but the buzzer's (held silent). The
HMG-01 Plus's Ethernet pins are this board's radio UART, bootloader line,
LED, RTC and button, and GPIO5 is its PSRAM's clock. Its bootloader is
its own image's (a PSRAM build for chip revision 3, app rollback on).

**The AVATTO GW90-TI** (`zrh-gw90`: the lite edition's ZNP image on
16 MB, field-reported on 0.7.x, docs/avatto-gw90.md) has the HMG-01 Plus's
wiring on 16 MB of flash and a table of its own,
`firmware/gw90/partitions.csv` (`hub_core::layout::safeboot16`): the same
front (`nvs` 20 KiB at 0x9000, `otadata` at 0xE000, the updater in
`factory` at 0x10000, 1 984 KiB), one 6 MiB app slot at 0x200000 and
`hubdata` of 8 MiB at 0x800000 (the gateways' 1 920 KiB map with the
converter banks and the web tools, then the Zigbee OTA image store). Its
updater is `src/board/lite.rs` with the feature `board-gw90`
(`tools/build-hub-firmware.sh --layout safeboot-gw90`, released as
`zrh-safeboot-<version>-gw90.bin`): LAN8720 and Wi-Fi with the pins of
`hub_core::profile::AVATTO_GW90`, `zrh-gw90-` images for 16 MB only, the
board id `avatto-gw90`. Its bootloader is its own image's (16 MB, app
rollback on); the updater gets the flash size from it.

**The eWeLink ZB-GW03** (`zrh-gw03`: the lite edition's EZSP image,
field-reported on 0.7.x, docs/zb-gw03.md) uses the lite table
(`firmware/lite/partitions-safeboot.csv`). Its updater is
`src/board/lite.rs` with the feature `board-gw03`
(`tools/build-hub-firmware.sh --layout safeboot-gw03`, released as
`zrh-safeboot-<version>-gw03.bin`): the LAN8720 at address 1 with its
power line GPIO16 (switched off and on before the EMAC starts, no reset
line) and the clock out on GPIO17, the pins of
`hub_core::profile::ZB_GW03`, the Wi-Fi station, `zrh-gw03-` images for
4 MB only, the board id `eachen-zb-gw03`. Its bootloader comes from its
own image's build (the lite settings: 4 MB, app rollback on). The
HMG-01 Plus's updater would bring the PHY up at address 0 and not
power it.

**The SONOFF ZBBridge-PR2** (`zrh-pr2`: `tbr-hub` for its ESP32-S3,
experimental, docs/sonoff-zbbridge-pr2.md) uses the same 16 MB table on
the S3 (`firmware/hub/partitions-16mb.csv`, the same rows as the GW90-TI's;
`Layout::Safeboot16` is told by its slots' places on either chip). Its
updater is the S3's (`src/board/s3.rs`) with the feature `board-pr2`
(`tools/build-hub-firmware.sh --layout safeboot-pr2`, its own target dir
`target-safeboot-pr2/`, released as `zrh-safeboot-<version>-pr2.bin`):
`zrh-pr2-` images for 16 MB built for octal PSRAM only, the board id
`sonoff-zbbridge-pr2` (or, for the experimental `zrh-pr2-matter`, which
it takes too, `sonoff-zbbridge-pr2-matter`: the board id the hub asked
for or last ran, so each image updates within its own channel); the
Thread BR board's updater installs `tbr-hub-`
images only, so neither takes the other's (their UART pins differ). The
hub maps the catalog's 1 920 KiB of its 8 MiB `hubdata`; the OTA image store
after it is read through `esp_partition`. No `coredump` partition: the image
has no core dump writer (`firmware/hub/sdkconfig.pr2`).

**The Egony S3-MG21** (`zrh-s3-mg21`: the gateway firmware with the EZSP
backend for its ESP32-S3FH4R2 Super Mini, untested on hardware,
docs/egony-s3-mg21.md) uses the S3's 4 MB table
(`firmware/hub/partitions-4mb.csv`; the gateway's `hubdata` accepts
`Layout::Safeboot4` for a board whose profile names it). Its updater is
the S3's with the feature `board-s3mg21` (`src/board/s3mg21.rs`;
`tools/build-hub-firmware.sh --layout safeboot-s3mg21`, its own target dir
`target-safeboot-s3mg21/`, released as
`zrh-safeboot-<version>-s3mg21.bin`): the hub's settings in the gateway's
NVS namespace (`zrh`), the Wi-Fi station, `zrh-s3-mg21-` images for 4 MB
only, the board id `s3-mg21`, its console on UART0
(`firmware/safeboot/sdkconfig.s3mg21`: the board's CH340C; the USB upload
stays on USB-Serial-JTAG, the Super Mini's own USB-C, usable only with the
carrier unpowered: [egony-s3-mg21.md](egony-s3-mg21.md#updates)). Its bootloader comes from its own image's
build (4 MB, quad PSRAM, app rollback on). On a V5LAN rev1.1S, which has
no CH340C, `zrh-s3-mg21-usj` has its own updater, the same with the feature
`board-s3mg21-usj` (`--layout safeboot-s3mg21-usj`,
`target-safeboot-s3mg21-usj/`, `zrh-safeboot-<version>-s3mg21-usj.bin`):
the board id `s3-mg21-usj`, its console and the upload on USB-Serial-JTAG
(the S3 updater's default). Both take `zrh-s3-mg21-` images: the two
images differ only in their console port
([egony-s3-mg21.md](egony-s3-mg21.md#v5lan-rev11s-without-the-ch340c)).

**The SONOFF Dongle Max CC2674P10** (`zrh-mp10`: the gateway firmware with
the ZNP backend for its ESP32-S3R8, untested on hardware,
docs/sonoff-dongle-mp10.md) uses the S3's 16 MB table
(`firmware/hub/partitions-16mb.csv`, the ZBBridge-PR2's). Its updater is the
S3's with the feature `board-mp10` (`src/board/mp10.rs`;
`tools/build-hub-firmware.sh --layout safeboot-mp10`, its own target dir
`target-safeboot-mp10/`, released as `zrh-safeboot-<version>-mp10.bin`):
the hub's settings in the gateway's NVS namespace (`zrh`), the board's
CH390 SPI Ethernet (`firmware/ch390`) next to the Wi-Fi station,
`zrh-mp10-` images for 16 MB only, the board id `sonoff-dongle-mp10`, its
console and USB upload on USB-Serial-JTAG (the dongle's USB-C port). Its
bootloader comes from its own image's build (16 MB, octal PSRAM, app
rollback on).
