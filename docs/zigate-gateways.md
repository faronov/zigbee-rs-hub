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
session, the keys exported, the plug and both remotes working. Not tested: any OpenLumi gateway, `jnflash`, `jn516x-tool` on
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

- `which jnflash jnprogrammer`: both present (OpenLumi package
  `jntools`). Its version, for the report: `opkg list-installed jntools`
  (OpenLumi 22.03, 23.05) or `apk list -I jntools` (24.10, 25.12). With
  `0.11-2`, `jnflash` always exits 0: only its output tells success.
- Room: `free -m` (the hub took 7–10 MB of RAM with a few devices),
  `df -h /overlay` (the binary 6.9 MB plus about 6 MB of data).
- **Copy** the hub and your board's image from your computer (OpenWrt's
  Dropbear has no SFTP, hence `-O`):

  ```sh
  scp -O zigbee-rs-hub-*-linux-armv7 jn516x-tool-linux-armv7 jn5169-hub-ncp-BOARD-*.bin root@GATEWAY:/tmp/
  ```

- **Stop whatever holds `/dev/ttymxc1`** (those installed: `ls
  /etc/init.d`), and keep it from starting at boot:

  ```sh
  /etc/init.d/zigbee2mqtt stop; /etc/init.d/zigbee2mqtt disable
  /etc/init.d/zesp32 stop;      /etc/init.d/zesp32 disable
  /etc/init.d/homeassistant stop   # ZHA: or remove its ZiGate integration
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
echo "94c6707e51a2ab9a5607dac683afbde9f79685d6d3cdf5108bb066987997504a  /tmp/jn5169-hub-ncp-DGNWG05LM-JN5169_M00_ETSI.bin" | sha256sum -c -
```

Only after `OK`, the one flash command:

```sh
/tmp/jn516x-tool-linux-armv7 flash --backup /tmp/jn-backup /tmp/jn5169-hub-ncp-DGNWG05LM-JN5169_M00_ETSI.bin
```

## Flash: Aqara ZHWG11LM

```sh
cat /tmp/sysinfo/board_name      # must print aqara,zhwg11lm: else stop here
echo "fa42132988c8a71666c7e114e318195bd9ab5895c798b67e973e55174af0fe05  /tmp/jn5169-hub-ncp-ZHWG11LM-ZHWG11LM_SKY66112.bin" | sha256sum -c -
```

Only after `OK`, the one flash command:

```sh
/tmp/jn516x-tool-linux-armv7 flash --backup /tmp/jn-backup /tmp/jn5169-hub-ncp-ZHWG11LM-ZHWG11LM_SKY66112.bin
```

## What the flash does, success and failure

Before it changes anything, `flash` checks the image (built for this
chip), the board against the image's radio settings (it refuses the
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
- **An error after the erase, or interrupted** (power, SSH): run the same
  command again. The chip then has no bootable image and starts only its
  bootloader (in ROM), so it cannot run half of anything; the backup check
  no longer matches the erased flash, so the repeat needs `--no-backup`
  instead of `--backup …` (your backup stays your way back).
- **Exit status 5**, `the chip may still be in its bootloader`: the tool
  could not return the chip to its firmware (GPIO): run `jn516x-tool info`
  once more, or power the gateway off and on.

The tool needs root, refuses while another process holds `/dev/ttymxc1`,
and runs only OpenLumi's EEPROM extension (`/usr/share/iot/`, sha256
`3a703b62…`).

Fallback, only if the tool cannot run: OpenLumi's `jnflash FILE
--eraseeeprom` (`--erasepdm` works only with `jntools` 0.11-3; with 0.11-2
`jnprogrammer` refuses it, writes nothing, and the wrapper still exits 0;
success is `Success!` and the `--probe` below).

## Probe, then run the hub

1. **Check** (read only):

   ```sh
   chmod +x /tmp/zigbee-rs-hub-*-linux-armv7
   /tmp/zigbee-rs-hub-*-linux-armv7 --radio /dev/ttymxc1 --backend zigate --probe --probe-rf-module JN5169_M00_ETSI
   ```

   On the ZHWG11LM: `--probe-rf-module ZHWG11LM_SKY66112`. Exit status 0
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
ring buffer in RAM: `logread -e zigbee-rs-hub`):

```sh
cat > /etc/init.d/zigbee-rs-hub <<'EOF'
#!/bin/sh /etc/rc.common
START=99
USE_PROCD=1
start_service() {
	procd_open_instance
	procd_set_param command /usr/bin/zigbee-rs-hub --radio /dev/ttymxc1 --backend zigate --data-dir /etc/zigbee-rs-hub/data --matter false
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
refused. The tool erases the whole flash, writes the backup's flash and
EEPROM, and reads both back. The old network comes back as it was when
the backup was taken: its frame counters go back to that time, and some
devices may ignore the coordinator until they join again. Devices paired
with the hub meanwhile are not in it.

Without a backup (a read-protected chip), only a public image is left:
check the board as above, then one command with the image for **that**
board:

- **DGNWG05LM**: OpenLumi's ZiGate firmware 3.24
  ([`ZigbeeNodeControlBridge_JN5169_COORDINATOR_115200.bin`](https://github.com/openlumi/ZiGate/releases/tag/20260908-0737--4764))
  for zigbee2mqtt, ZHA or Zesp, or Lumi-Router 26.10.0
  ([`LumiRouter-DGNWG05LM.bin`](https://github.com/igorlistopad/Lumi-Router-JN5169/releases/tag/26.10.0)):
  `jnflash FILE --eraseeeprom`.
- **ZHWG11LM**: Lumi-Router 26.10.0
  ([`LumiRouter-ZHWG11LM.bin`](https://github.com/igorlistopad/Lumi-Router-JN5169/releases/tag/26.10.0)),
  which sets its SKY66112 up: `jnflash FILE --eraseeeprom`. Not ZiGate
  3.24: it has no settings for this front end.
- The vendor's original radio firmware: only from your own backup.
