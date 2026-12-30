**English** | [Русский](ncp-update.ru.md)

# Updating a zigbee-rs radio over its own link (`FW_*`)

A zigbee-rs NCP that reports `NCP_FW_UPDATE` (the ESP32-H2 and ESP32-C6
NCPs) takes a new firmware over its ZRHP link. The image goes into the
radio's other application slot while the radio keeps running the network.
The radio then restarts on it once as a trial, and the hub confirms it only
when the network is back. If that does not happen, the radio returns to its
previous image by itself. Nothing is flashed through the radio's
bootloader, and the hub does not restart.

The hub chooses this path by itself when it can
(`ncp/update/start` `method` `auto`). Otherwise it uses its recovery path:
on the S3 boards, the H2's ROM loader
([sonoff-zbbridge-pr2.md](sonoff-zbbridge-pr2.md#the-h2s-firmware)).
`auto` takes the recovery path only for a lasting reason:

- the radio does not offer `FW_*` (no `NCP_FW_UPDATE`);
- it is another product, or is built for another board or chip;
- the staged file is the app, not the in-band update file;
- the radio has not answered the hub for 30 seconds;
- the layout changes: the radio's running firmware does not fit its flash
  (`network/info` `fault` `ncp_layout_mismatch`);
- the image or its partition table is laid out for more flash than the
  radio reports (refused on any path). The radio reports its chip's flash,
  not its running layout's: the 4 MB release image on an 8 or 16 MB H2 or
  C6 is no layout change and goes over `FW_*` as on a 4 MB one.

A layout change never goes over `FW_*` (it would write into the running
layout's slot), and through the ROM loader only with the bootloader and the
partition table staged with the app (the release's merged image, or all its
parts): an app alone would run under the old partition table and later
updates would not agree with it. `ncp/update/start` and `ncp/update/online`
answer `ncp_layout_mismatch` otherwise; a staged partition table must be laid
out for the app's flash too. The radio's running layout is known only by its
fault (the hub does not read the radio's partition table before flashing).

A session that is only resynchronising or resuming, or a radio that is
restarting, is waited for (up to 30 seconds). The web UI asks for `zrhp`
whenever the radio takes `FW_*`, so its update never falls back to the ROM
loader. One
code path serves every hub: `hub_app::ncpfw` runs on the S3, on Linux and
in `hubctl serve`.

## The file

The release's in-band update file is `zrhp-ncp-<board>-<version>-fw-signed.bin`
(manifest `fw_update.file`, release statement role `fw_update`). It is the
radio's app in an MCUboot (imgtool) envelope, signed with the NCP's own
key. The radio checks that signature. Before the hub sends a byte, it
checks:

1. **Where the file came from.**
   - The hub's own download (`ncp/update/online`): the release manifest and
     its signature against the release keys compiled into the hub, and the
     file against the manifest's size and SHA-256 as it arrives. An
     unsigned release is refused.
   - An upload with its release statement (`release` in
     `ncp/update/begin`, from the release's `image-signatures.json` or the
     web flasher's `releases.json`): the statement against the release
     keys, then the file's SHA-256 against the statement.
   - An upload without a statement is taken and labelled
     `unauthenticated`, as with the hub's own update. The radio's
     signature check is then the only gate.
2. **What the file is.** An MCUboot envelope with its TLV areas, around an
   ESP image for this board's chip. The image must be a zigbee-rs NCP
   built for this board, and the envelope's version must be the image's.
3. **The version.** An older image needs `allow_downgrade`. The hub then
   sets `FW_BEGIN` flags bit0, which only a development NCP build honours.
   The version the radio runs needs `reinstall` (it goes into the other
   slot). The hub's own update follows the same rule: the newest release
   must not be older than the running one, and an older release only by
   its tag. The rule also applies when the in-band update file goes
   through the ROM loader: that path checks no version itself, and the
   radio's own `FW_BEGIN` check does not run. A radio that does not answer
   has no version to compare.

## The update

1. `FW_GET_SLOTS`: refused while the radio runs a trial image that is not
   confirmed yet (its other slot is the rollback target).
2. The network is backed up with its keys and kept (`network/backup`
   `keep`, as before a ROM-loader flash).
3. `FW_BEGIN`, then `FW_WRITE` in the radio's `max_chunk`, two in flight.
   The link's credits and RTS/CTS pace the transfer.
4. `FW_FINISH`: the radio verifies the image. zigbee-rs NCP 0.1.10 keeps
   its link up meanwhile. Older NCPs fall silent for a few seconds, and
   the hub waits for the link to resynchronise.
5. `FW_ACTIVATE`: the radio restarts on the image as a trial.
6. The new session must come with a new cookie, from the activated slot,
   with the image's version. The hub resumes the network and sends
   `FW_CONFIRM` only in one of two cases:
   - The network the hub owns is up again, and the radio's NWK frame
     counter is not below the one read just before `FW_ACTIVATE` (nor
     below the last checkpoint the hub stored).
   - The hub has no network of its own, and the radio has none either.

   A radio that comes back without the hub's network (`lost`), with
   another network (`mismatch`), or with one the hub only observes is not
   confirmed, although the radio itself would accept `FW_CONFIRM` without
   a network. The trial is left unconfirmed and the job reports why. The
   hub then resets the radio once (`SYS_RESET`, a reboot, not a factory
   reset), so that it returns to its previous image at once rather than
   keep the network down until its trial window (10 minutes) ends. The
   next session reports the rollback and resumes the network. A trial
   refused for its frame counter runs the network; it returns to its
   previous image at its next reset or when its trial window ends.

If something fails:

- **A refused file, a failed transfer or an `FW_FINISH` that fails:**
  nothing is activated (`FW_ABORT`).
- **An activation the radio did not restart into within 2 minutes:** it
  is aborted, and the radio selects its running image again.
- **A trial image that does not come back with the network, or is reset
  before its confirmation:** the radio returns to its previous image, and
  the job reports `rolled_back`.

## Using it

**Web UI, Settings › Zigbee radio firmware.**

- **Check for update, then Install.** This installs the offered release
  over the radio's own link when the radio takes `FW_*`:
  - a hub with TLS downloads the release itself;
  - otherwise the browser downloads the file from the web flasher site,
    with its statement, once the site carries it (its generator in
    zigbee-rs copies the in-band update files of the boards a hub
    installs).

  Otherwise the app goes through the ROM loader.
- **Upload.** Upload takes a `…-fw-signed.bin` (it recognises the envelope),
  and **Flash…** installs it.
- **Progress and result.** The card shows the transfer's progress, the
  result and how long the radio verified.

**API:**

| Request | Fields | Result |
|---|---|---|
| `ncp/update/status` | | `release_board`: the zigbee-rs NCP release board whose image fits the radio's flash as it reports it (the Thread BR board's 2 MB H2: `thread-br-h2-ncp-2mb`, from NCP 0.1.11; null with `release_board_why` when this hub knows none for that flash); `zrhp`: `supported`, `why_not`, `running`, `release_board`, `job` (`running`, `phase`, `sent`, `total`, `result`: `confirmed`, `rolled_back` or `failed`, `message`, `timings`); `online`: the hub downloads releases itself |
| `ncp/update/begin` | `part` `fw_update`, `size`, `sha256`, `release` | as for the app |
| `ncp/update/chunk`, `ncp/update/end`, `ncp/update/abort` | | as for the app |
| `ncp/update/start` | `confirm`, `method` (`auto`, `zrhp`, `rom`), `allow_downgrade`, `reinstall`, `force` (no backup when it fails) | `method` taken |
| `ncp/update/online` | `confirm`, `tag` (default: the newest release), `allow_downgrade`, `reinstall` | the hub downloads the file, checks it and starts |

`timings` holds:

- `transfer_ms`;
- `verify_ms` and `verify_silence_ms` (the longest time the radio sent
  nothing during `FW_FINISH`);
- `activate_ms` and `activate_silence_ms`;
- `restart_ms`;
- `link_resyncs` (link losses and restarts during the update, the restart
  into the new image included).

**Where it runs.**

- **The S3 boards (Thread BR board, ZBBridge-PR2).** Through
  `ncp/update/*`, alongside the ROM-loader path. The images with TLS (the
  8 MB and PR2 images) download releases themselves. The 4 MB images
  take the file from the browser, or as an upload.
- **The Linux hub.** For a zigbee-rs NCP on USB (the ESP32-H2 or ESP32-C6
  DevKit's USB-Serial-JTAG). The board is taken from the radio
  (`SYS_GET_INFO.board`). The ROM-loader path is not on Linux: a radio
  that does not take `FW_*` is updated with esptool.
- **`hubctl serve`.** The same as the Linux hub.

## On hardware

Measured with zigbee-rs NCP 0.1.9 and a 0.1.10 development build, through
`hubctl serve` and the S3 in bridge mode at 921 600 baud, on both ESP32-H2
boards:

- **Transfer.** A 780 KB file took 31–35 s.
- **Restart.** The trial image's session came 0.7–0.9 s after
  `FW_ACTIVATE`, and the hub confirmed it within 0.4 s.
- **Verification.**
  - The 0.1.9 radio answered `FW_FINISH` after 3.4 s, silent the whole
    time (the link was lost and resynchronised), and `FW_ACTIVATE` after
    1.5 s, silent too.
  - A first 0.1.10 build, one verification step per loop pass, answered
    after 6.0 s and 5.8 s, never silent for more than 0.53 s.
  - The current 0.1.10 source, several steps per pass (measured on the
    ZBBridge-PR2), answered after 2.6 s and 2.3 s, never silent for more
    than 0.51 s.
- **Rollback.** A trial held unconfirmed and then reset went back to the
  previous image, and the job reported it.
- **Refusals before sending.** A statement whose signature did not verify,
  and an older image without `allow_downgrade`, were refused before
  anything was sent.

The hub firmware's own job and the browser's download have since updated the
radios of a Thread BR board and a ZBBridge-PR2. Not run on hardware yet: the
Linux hub with a USB radio.
