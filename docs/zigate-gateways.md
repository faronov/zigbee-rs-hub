**English** | [Русский](zigate-gateways.ru.md)

# Test kit: the hub on JN5169 gateways

For testers: the Linux hub (one static armv7 binary with the ZiGate
backend), a backup tool for the radio, and the JN5169 **Hub NCP**
coordinator images for the i.MX6ULL
gateways running [OpenLumi](https://openlumi.github.io/) (OpenWrt):
Xiaomi Gateway EU **DGNWG05LM** (`lumi.gateway.mieu01`) and Aqara Hub
**ZHWG11LM**. This is stage 2; stage 1, a read-only backup of the radio,
comes first: [zigate-gateways-backup.md](zigate-gateways-backup.md).
Everything below is typed in the gateway's shell (SSH as
root). The same binary runs on any armv7 Linux with a ZiGate on a serial
port or behind `ser2net`.

> **Everything on the radio is replaced.** Flashing erases the radio's
> whole flash, and these steps always erase its EEPROM (the persistent
> data) too: the old radio firmware and the network it held are gone, and
> every device must be paired again. Take the backup below first: it is
> the only way back to the old firmware and network. A read-protected
> JN5169 refuses to be read; then there is no backup and the vendor's
> image may be impossible to restore (the tool tells, before anything is
> changed). The gateway's radio becomes a coordinator: a gateway that
> worked as a router (Lumi-Router) stops routing for its old network.

**Status: test build, not a release; neither gateway has run it.** One
JN5169 module (without PA/LNA, on a USB-UART, the hub on macOS) has run
the Hub NCP image with this hub: the session; adopting the network left
in the EEPROM; a backup with keys; permit join, joins, leaves, rejoins;
interviews of a mains plug and two sleepy remotes; requests queued for
a sleepy remote sent at its next frame; button events of two remotes;
plug toggles from the hub (62–83 ms); the RESET button; the USB adapter
unplugged and plugged in (twice with the fix: a new session within
0.35 s); the module flashed with an earlier build of the `JN5169_M00_ETSI`
image, before the persistence-check fixes (whole flash erased, through
hwlab's programmer): network up at the first
session, the keys exported, the plug and both remotes working. Not tested: any OpenLumi gateway, `jn516x-tool` on
real hardware (it ran against a simulated bootloader only), the RF output
(the limits are the variant tables'), group commands and broadcasts. Details:
[zigate-backend.md](zigate-backend.md) (Hardware run) in the hub's
repository.

## Kit

| File | What |
|---|---|
| `zigbee-rs-hub-<version>-linux-armv7` | the hub: static (musl), armv7 hard-float, 6.9 MB; the version ends in `-zigate-test.N` |
| `jn5169-hub-ncp-*.bin` | the radio images, named by board (table below) |
| `jn516x-tool-linux-armv7` | backs up, checks, flashes and restores the radio (flash and EEPROM); static, 3.5 MB; source: [hwlab](https://github.com/faronov/hwlab) `cmd/jn516x-tool` |
| `zigate-gateways.md`, `zigate-gateways.ru.md` | this guide |
| `SHA256SUMS` | checksums |

## Which image for which gateway

| Gateway | Radio | Image | TX limit |
|---|---|---|---|
| **Xiaomi DGNWG05LM** | JN5169, no front end | **`jn5169-hub-ncp-DGNWG05LM-JN5169_M00_ETSI.bin`** | +8 dBm (NXP JN5169-001-M00, ETSI), FEM lines off |
| **Aqara ZHWG11LM** | JN5169 + SKY66112 front end | **`jn5169-hub-ncp-ZHWG11LM-ZHWG11LM_SKY66112.bin`** | JN5169 −2 dBm, channel 26 −10 dBm; FEM on |
| ZiGate v1, a JN5169 module or stick without PA/LNA (EU) | JN5169 | `jn5169-hub-ncp-module-JN5169_M00_ETSI.bin` (the same bytes as DGNWG05LM's) | +8 dBm |
| the same, stock ZiGate radio settings | JN5169 | `jn5169-hub-ncp-module-LEGACY.bin` | none of its own (chip maximum +10 dBm); NXP's JN5168-M05 high-power call, FEM lines on |
| GTW360 and other armv7 boxes | their own radio (nRF52840 or CC2652 in known GTW360 units) | none: a ZiGate on USB or `ser2net` | |

> **Never cross the front-end images.** The ZHWG11LM image drives the
> SKY66112's control lines; on a board without that front end those
> lines go to whatever is wired there. The other images leave a front end
> off: on ZHWG11LM the radio is deaf and mute, and LEGACY drives it
> without a limit (overdrive). Each gateway's section below checks the
> board first.

## Before you start

- `ls -l /usr/share/iot/FlashProgrammerExtension_JN5169.bin`: present
  (OpenLumi package `jntools`; the tool reads and erases the EEPROM with it).
- Room: `free -m` (the hub took 7–10 MB of RAM with a few devices),
  `df -h /overlay` (the binary 6.9 MB plus about 6 MB of data).
- **Check the kit on your computer** (`sha256sum -c SHA256SUMS`; macOS:
  `shasum -a 256 -c SHA256SUMS`), then **copy** the hub, the tool, your
  board's image and `SHA256SUMS` (OpenWrt's Dropbear has no SFTP, hence
  `-O`):

  ```sh
  scp -O zigbee-rs-hub-*-linux-armv7 jn516x-tool-linux-armv7 jn5169-hub-ncp-BOARD-*.bin SHA256SUMS root@GATEWAY:/tmp/
  ```

  On the gateway, check the hub and the tool again and make them
  executable (the image is checked by `flash` itself):

  ```sh
  cd /tmp && grep -E ' (zigbee-rs-hub-.*-linux-armv7|jn516x-tool-linux-armv7)$' SHA256SUMS | sha256sum -c - && chmod +x zigbee-rs-hub-*-linux-armv7 jn516x-tool-linux-armv7
  ```

  Both lines must say `OK`; otherwise copy again.

- **Stop whatever holds `/dev/ttymxc1`** (those installed: `ls
  /etc/init.d`), and keep it from starting at boot:

  ```sh
  /etc/init.d/zigbee2mqtt stop; /etc/init.d/zigbee2mqtt disable
  /etc/init.d/zesp32 stop;      /etc/init.d/zesp32 disable
  /etc/init.d/homeassistant stop; /etc/init.d/homeassistant disable   # if ZHA uses the ZiGate (or remove that integration, then start it again)
  for f in /proc/[0-9]*/fd/*; do [ "$(readlink $f)" = /dev/ttymxc1 ] && echo $f; done
  ```

  The last line must print nothing (it names `/proc/PID/fd/N` of a
  holder).

## Back up the radio first (stage 1)

This stage is only for a gateway with a **verified backup** of its radio
from stage 1 ([zigate-gateways-backup.md](zigate-gateways-backup.md)):
its script ended with `RESULT: backup complete and checked`, and the copy
on your computer passed `sha256sum -c SHA256SUMS` with the sums of its
report. The backup holds the network key, the link keys and the frame
counters: **never share it**, not in a report either. Copy it (back) to
the gateway:

```sh
scp -O -r ./jn-backup-DATE root@GATEWAY:/tmp/jn-backup
```

`flash` checks it again before it changes anything (this chip's, with its
EEPROM, the chip's flash still equal to it).

## Flash: Xiaomi DGNWG05LM

```sh
cat /tmp/sysinfo/board_name      # must print xiaomi,dgnwg05lm: else stop here
```

The one flash command (`--sha256` is this image's; the tool refuses any
other file, a truncated copy included):

```sh
/tmp/jn516x-tool-linux-armv7 flash --backup /tmp/jn-backup --sha256 bef68eaec3e3de87d440a066d85400dd37c7514db28b05c7398e5feb6bb844f3 /tmp/jn5169-hub-ncp-DGNWG05LM-JN5169_M00_ETSI.bin
```

## Flash: Aqara ZHWG11LM

```sh
cat /tmp/sysinfo/board_name      # must print aqara,zhwg11lm: else stop here
```

The one flash command (`--sha256` is this image's; the tool refuses any
other file, a truncated copy included):

```sh
/tmp/jn516x-tool-linux-armv7 flash --backup /tmp/jn-backup --sha256 ae8f2fe52de0fa44a33823d2b7c8da5383fadb1d68dc6aa2f84588a042ef8360 /tmp/jn5169-hub-ncp-ZHWG11LM-ZHWG11LM_SKY66112.bin
```

## What the flash does, success and failure

Before it changes anything, `flash` checks the image (its SHA-256, complete
by its own header, built for this chip), the board against the image's radio settings (it refuses the
ZHWG11LM image on the DGNWG05LM and the reverse), the backup (this chip's,
with the EEPROM, the chip's flash still equal to it) and that the EEPROM
can be reached. Then it erases the **whole** flash, erases the EEPROM (the
old network: a fresh start, pair every device again), writes the image
with its boot header last, reads it back, resets the chip and asks the new
firmware for its version.

- **Success**: `flashed … EEPROM erased; image read back equal` and `the
  new firmware answers: version 3.23`.
- **Refused** (another board, a backup of another chip, no EEPROM in the
  backup, the flash changed since the backup): nothing was changed; send
  the output.
- **Interrupted, or an error after the erase** (Ctrl-C, a dropped SSH
  session): do not repeat blindly; look first:

  ```sh
  /tmp/jn516x-tool-linux-armv7 info
  ```

  - `application   none`: the flash was interrupted before its last step
    (the boot header is written last), so the chip starts only its
    bootloader (in ROM) and cannot run half of anything. Repeat the same
    flash command with `--retry` after `--backup /tmp/jn-backup`: the
    backup is checked again as before, only the flash must now hold no
    boot header instead of being equal to it.
  - `application   present`: the image is complete; run the probe below.
    The Hub NCP ABI there: done. Anything else: send the outputs.
- **Power lost** (the gateway restarted): `/tmp` is RAM and is empty now.
  Copy the hub, the tool, the image, `SHA256SUMS` and your backup again
  from your computer, check them all again (the steps above and stage 1's
  `sha256sum -c` of the backup), stop the services again, then `info` as
  above.
- **Exit status 5**, `the chip may still be in its bootloader`: the tool
  could not return the chip to its firmware (GPIO): run `jn516x-tool info`
  once more, or power the gateway off and on.

The tool needs root, refuses while another process holds `/dev/ttymxc1`,
and runs only OpenLumi's EEPROM extension (`/usr/share/iot/`, sha256
`3a703b62…`).

If the tool cannot run at all, stop and send its output: this procedure
has no other flasher.

## Probe, then run the hub

1. **Check** (read only):

   On the **DGNWG05LM**:

   ```sh
   /tmp/zigbee-rs-hub-*-linux-armv7 --radio /dev/ttymxc1 --backend zigate --probe --probe-rf-module JN5169_M00_ETSI
   ```

   On the **ZHWG11LM**:

   ```sh
   /tmp/zigbee-rs-hub-*-linux-armv7 --radio /dev/ttymxc1 --backend zigate --probe --probe-rf-module ZHWG11LM_SKY66112
   ```

   Exit status 0
   and `"usable": true` only for the right image: `"hub_abi": "1.0"`, the
   board's `"rf_module"`, `"found": "ZiGate 3.23 with the Hub NCP ABI 1.0 …"`.
   *stock* in `found`: the write did not happen; flash again. `run --probe
   again`: the radio did not answer `HUB_INFO` (busy or booting): wait a
   few seconds and ask again.

2. **Install** with the data on persistent storage, and make the API
   token yourself, so that it is never printed:

   ```sh
   cp /tmp/zigbee-rs-hub-*-linux-armv7 /usr/bin/zigbee-rs-hub
   umask 077; mkdir -p /etc/zigbee-rs-hub/data
   [ -s /etc/zigbee-rs-hub/data/token ] || tr -dc a-f0-9 </dev/urandom | head -c 24 >/etc/zigbee-rs-hub/data/token
   ```

3. **Run** it in the foreground (Ctrl-C stops it):

   ```sh
   zigbee-rs-hub --radio /dev/ttymxc1 --backend zigate --data-dir /etc/zigbee-rs-hub/data --matter false
   ```

4. **Open** `http://GATEWAY:8080/` and give the token (`cat
   /etc/zigbee-rs-hub/data/token`). The page is reachable from the whole
   LAN; every request needs the token. To keep it off the LAN, add
   `--listen 127.0.0.1` and use `ssh -L 8080:127.0.0.1:8080
   root@GATEWAY`. Then: form a network, Permit join, pair a device, its
   page (interview, entities, commands).

Optional, **start at boot** (procd; the output goes to the system log, a
ring buffer in RAM: `logread -e zigbee-rs-hub`). It listens on the loopback
only (`--listen 127.0.0.1`: open the page through `ssh -L`); drop that
option only if the page must be reachable from the LAN (with the token):

```sh
cat > /etc/init.d/zigbee-rs-hub <<'EOF'
#!/bin/sh /etc/rc.common
START=99
USE_PROCD=1
start_service() {
	procd_open_instance
	procd_set_param command /usr/bin/zigbee-rs-hub --radio /dev/ttymxc1 --backend zigate --data-dir /etc/zigbee-rs-hub/data --matter false --listen 127.0.0.1
	procd_set_param respawn 3600 5 0
	procd_set_param stdout 1
	procd_set_param stderr 1
	procd_close_instance
}
EOF
chmod +x /etc/init.d/zigbee-rs-hub
/etc/init.d/zigbee-rs-hub enable && /etc/init.d/zigbee-rs-hub start
echo /etc/zigbee-rs-hub/ >> /etc/sysupgrade.conf   # sysupgrade keeps the data
```

Leave the hub's self-update off (the default): a release would replace
the test build with one without the ZiGate backend.

## What to send back

- The gateway, the image file, the stage-1 report
  (`jn-backup-DATE.report.txt`; not the backup itself), the `flash` output, `free -m`, `df -h /overlay`, the
  `--probe` output.
- The log: the web UI's Diagnostics card (Refresh, then Logs), or with
  the boot script `logread -e zigbee-rs-hub > /tmp/zigbee-rs-hub.log`
  (bounded: the system log's ring). The log has no key and no token (the
  token you made is only read); it has device IEEE addresses. Never send
  the `data` directory or its `token`. More detail only when asked:
  `--log-level debug` (or `trace`: every radio frame) in the boot script,
  so that it stays in the bounded ring.
- What you did, expected and saw, with the time; for a misbehaving
  device, Report device support on its page.

## Way back

**Your own backup** brings back the old firmware and network. Stop the hub
first (Ctrl-C, or `/etc/init.d/zigbee-rs-hub stop` and `disable`), copy
the backup and the tool to `/tmp`, then:

```sh
/tmp/jn516x-tool-linux-armv7 restore --confirm-restore FACTORY_MAC /tmp/jn-backup
```

`FACTORY_MAC` is the one `info` printed; a backup of another chip is
refused. The tool erases the whole flash, writes the backup's EEPROM, then
its flash with the boot header last, and reads both back. Interrupted
before its end, `info` says `application   none`: run the restore again.
Interrupted during the final read-back (no `read back equal` printed),
`info` says `application   present`: the restored firmware may start,
unverified; run the restore again all the same. The old network comes back as it was when
the backup was taken: its frame counters go back to that time, and some
devices may ignore the coordinator until they join again. Devices paired
with the hub meanwhile are not in it.

This stage is only for gateways with a verified backup, so the backup is
the way back. Public images exist for each board outside this procedure
(DGNWG05LM: OpenLumi's ZiGate firmware 3.24 or Lumi-Router; ZHWG11LM:
Lumi-Router only, which sets its SKY66112 up, never ZiGate 3.24, which has
no settings for this front end); the vendor's original radio firmware
comes back only from your own backup.
