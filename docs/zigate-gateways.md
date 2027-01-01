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
> every device must be paired again. A verified backup from stage 1 comes
> first: it is the only way back to the old firmware and network. A
> read-protected JN5169 refuses to be read: without a backup a gateway is
> not eligible for this stage. The gateway's radio becomes a coordinator: a gateway that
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
| `zigbee-rs-hub-<version>-linux-armv7` | the hub: static (musl), armv7 hard-float, 7.0 MB; the version ends in `-zigate-test.N` |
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
  `df -h /overlay` (the binary 7.0 MB plus about 6 MB of data).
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

## Is this gateway eligible?

Go on only when all three hold; otherwise stop here (nothing was changed,
every service still runs):

1. Stage 1 ([zigate-gateways-backup.md](zigate-gateways-backup.md)) ended
   with `RESULT: backup complete and checked` on this gateway.
2. Its copy on your computer passed `sha256sum -c SHA256SUMS`, with the
   sums of its report.
3. The Zigbee network on this gateway is **expendable**: every device on
   it will be paired again, and you accept that the old network may not
   come back (the restore has not run on a gateway yet).

The backup holds the network key, the link keys and the frame counters:
**never share it**, not in a report either. Copy it to a **new** directory
on the gateway (`mkdir` fails when the name exists: then pick another new
name and use it everywhere below; copying into an existing directory
would nest the backup one level deeper):

```sh
ssh root@GATEWAY mkdir /tmp/jn-copy
scp -O -r ./jn-backup-DATE root@GATEWAY:/tmp/jn-copy/
```

On the gateway, check **that** copy:

```sh
cd /tmp/jn-copy/jn-backup-DATE && sha256sum -c SHA256SUMS && /tmp/jn516x-tool-linux-armv7 check /tmp/jn-copy/jn-backup-DATE
```

Every file `OK`, and `check` prints `flash … and EEPROM … match the
manifest` with the factory MAC of the stage-1 report. `(no EEPROM copy)`,
another MAC or any error: stop here. Below, `/tmp/jn-copy/jn-backup-DATE`
is this checked copy; `flash` checks it once more before it changes
anything (this chip's, with its EEPROM, the chip's flash still equal to
it).

## Stop the radio's services

Before stopping anything, save the running and boot states in `/root`.
Repeating this step keeps the first complete record.

```sh
if ! grep -qx '# complete' /root/zrh-services 2>/dev/null; then
  ok=yes
  : > /root/zrh-services.new || ok=no
  for s in zigbee2mqtt zesp32 homeassistant; do
    [ -x /etc/init.d/$s ] || continue
    j=$(ubus call service list "{\"name\":\"$s\"}") || { ok=no; break; }
    r=no; echo "$j" | grep -q '"running": true' && r=yes
    e=no; /etc/init.d/$s enabled && e=yes
    echo "$s $r $e" >> /root/zrh-services.new || { ok=no; break; }
  done
  [ "$ok" = yes ] && echo "# complete" >> /root/zrh-services.new &&
    sync && mv /root/zrh-services.new /root/zrh-services && sync
fi
grep -qx '# complete' /root/zrh-services 2>/dev/null && cat /root/zrh-services || echo "NO RECORD: do not go on (run this block again)"
```

`NO RECORD`: stop here and repeat the block. Continue only if the last
line is `# complete`.
Stop the Zigbee services and keep them from starting at boot, then look
for what still holds the port:

```sh
grep -qx '# complete' /root/zrh-services && for s in zigbee2mqtt zesp32; do [ -x /etc/init.d/$s ] && { /etc/init.d/$s stop; /etc/init.d/$s disable; }; done
for f in /proc/[0-9]*/fd/*; do [ "$(readlink $f)" = /dev/ttymxc1 ] && p=${f#/proc/} && echo "PID ${p%%/*}: $(tr '\0' ' ' < /proc/${p%%/*}/cmdline)"; done
```

The last line must print nothing. Only if it names Home Assistant (`hass`,
or `python3` with `homeassistant`), ZHA uses the ZiGate: remove the ZHA
integration in Home Assistant and restart it, or stop it and keep it from
starting:

```sh
grep -qx '# complete' /root/zrh-services && { /etc/init.d/homeassistant stop; /etc/init.d/homeassistant disable; }
```

then run the check line again; it must print nothing. Anything else it
names: stop here. To give up before the flash, put every noted service
back as it was, each state on its own (enabled or not, running or not):

```sh
grep -qx '# complete' /root/zrh-services && while read s r e; do [ "$s" = "#" ] && continue; if [ "$e" = yes ]; then /etc/init.d/$s enable; else /etc/init.d/$s disable; fi; [ "$r" = yes ] && /etc/init.d/$s start; done < /root/zrh-services
```

## Flash: Xiaomi DGNWG05LM

```sh
cat /tmp/sysinfo/board_name      # must print xiaomi,dgnwg05lm: else stop here
```

The one flash command (`--sha256` is this image's; the tool refuses any
other file, a truncated copy included):

```sh
/tmp/jn516x-tool-linux-armv7 flash --backup /tmp/jn-copy/jn-backup-DATE --sha256 bef68eaec3e3de87d440a066d85400dd37c7514db28b05c7398e5feb6bb844f3 /tmp/jn5169-hub-ncp-DGNWG05LM-JN5169_M00_ETSI.bin
```

## Flash: Aqara ZHWG11LM

```sh
cat /tmp/sysinfo/board_name      # must print aqara,zhwg11lm: else stop here
```

The one flash command (`--sha256` is this image's; the tool refuses any
other file, a truncated copy included):

```sh
/tmp/jn516x-tool-linux-armv7 flash --backup /tmp/jn-copy/jn-backup-DATE --sha256 ae8f2fe52de0fa44a33823d2b7c8da5383fadb1d68dc6aa2f84588a042ef8360 /tmp/jn5169-hub-ncp-ZHWG11LM-ZHWG11LM_SKY66112.bin
```

## What the flash does, success and failure

Before it changes anything, `flash` checks the image (its SHA-256, complete
by its own header, built for this chip), the board against the image's
radio settings (it refuses the ZHWG11LM image on the DGNWG05LM and the
reverse), the backup (this chip's, with the EEPROM, the chip's flash still
equal to it) and that the EEPROM can be reached. Then it erases the
**whole** flash, erases the EEPROM (the old network: a fresh start, pair
every device again), writes the image with its boot header last, reads it
back, resets the chip and asks the new firmware for its version.

- **Success**: `flashed … EEPROM erased; image read back equal` and `the
  new firmware answers: version 3.23`.
- **Refused** (another board, a backup of another chip, no EEPROM in the
  backup, the flash changed since the backup): nothing was changed; send
  the output.
- **Interrupted, an error, or the power lost**: do not repeat blindly.
  1. After a power loss (the gateway restarted) `/tmp` is empty: copy the
     kit and check it as in *Before you start*, then copy the backup to a
     new directory and check that copy as in *Is this gateway eligible?*.
     Check that nothing holds `/dev/ttymxc1` (the services stay disabled).
  2. Ask what the flash holds, with your board's image and the digest of
     its flash command:

     ```sh
     /tmp/jn516x-tool-linux-armv7 info --image /tmp/jn5169-hub-ncp-BOARD-….bin --sha256 HEX
     ```

  3. Decide by its `application` line:

     | `application` | What the flash holds | Next |
     |---|---|---|
     | `the image, verified` | the new image, complete and equal to the file | the probe below |
     | `none`, `invalid`, `the image, interrupted` | the flash was erased and the write did not end (no boot header, a broken one, the first block torn, or the image's bytes still erased) | the same flash command with `--retry` after `--backup …`: the backup is checked again as before, only the flash must now be one of these instead of equal to it |
     | `the image, corrupt` | the image's header over other programmed bytes: a failed write, or another application with the same header (the tool cannot tell) | no `--retry` (refused): restore your backup (*Way back*), then the flash command again |
     | `another application` | another firmware: the old one when the power went before the erase | the same flash command without `--retry`; it goes on only while the flash still equals the backup. `not the backup's`: stop and send the outputs |
     | `unknown`, or an error | the tool could not read it | `info` again, or power the gateway off and on; then send the outputs |

     Only `the image, verified` shows that the new image is installed: an
     answer of the Hub NCP ABI to the probe alone does not.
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
   *stock* in `found`: another firmware runs; ask `info --image` and decide
   as in *What the flash does* (never flash again blindly). `run --probe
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
	# Time to save the data at a stop (procd's default is 5 s).
	procd_set_param term_timeout 75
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
first (Ctrl-C, or `/etc/init.d/zigbee-rs-hub stop` and `disable`). When
`/tmp` no longer holds them (a restart empties it), copy the tool and check
it as in *Before you start*, and copy the backup to a new directory and
check that copy as in *Is this gateway eligible?*. Then:

```sh
/tmp/jn516x-tool-linux-armv7 restore --confirm-restore FACTORY_MAC /tmp/jn-copy/jn-backup-DATE
```

`FACTORY_MAC` is the one `info` printed; a backup of another chip is
refused. The tool erases the whole flash, writes the backup's EEPROM, then
its flash with the boot header last, and reads both back. Interrupted
before its end, `info` says `application   none` or `invalid`: run the
restore again. Interrupted during the final read-back (no `read back
equal` printed), `info` says `application   present, unverified`: the
restored firmware may start, unverified; run the restore again all the
same. The old network comes back as it was when the backup was taken: its frame counters go back to that time, and some
devices may ignore the coordinator until they join again. Devices paired
with the hub meanwhile are not in it.

The services noted before the flash are put back as they were only by
you, once the restore ended well:

```sh
grep -qx '# complete' /root/zrh-services && while read s r e; do [ "$s" = "#" ] && continue; if [ "$e" = yes ]; then /etc/init.d/$s enable; else /etc/init.d/$s disable; fi; [ "$r" = yes ] && /etc/init.d/$s start; done < /root/zrh-services
```

This stage is only for gateways with a verified backup, so the backup is
the way back. Public images exist for each board outside this procedure
(DGNWG05LM: OpenLumi's ZiGate firmware 3.24 or Lumi-Router; ZHWG11LM:
Lumi-Router only, which sets its SKY66112 up, never ZiGate 3.24, which has
no settings for this front end); the vendor's original radio firmware
comes back only from your own backup.
