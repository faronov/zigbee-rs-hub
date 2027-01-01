**English** | [Русский](zigate-gateways-flash.ru.md)

# Test kit: the hub on JN5169 gateways (flash without a backup)

For testers on an **expendable** Zigbee network: the Linux hub (one static
armv7 binary with the ZiGate backend), a tool that flashes the radio, and
the JN5169 **Hub NCP** coordinator images for the i.MX6ULL gateways running
[OpenLumi](https://openlumi.github.io/) (OpenWrt): Xiaomi Gateway EU
**DGNWG05LM** (`lumi.gateway.mieu01`) and Aqara Hub **ZHWG11LM**. Everything
is typed in the gateway's shell (SSH as root).

> **No way back.** The flash erases the radio's whole flash and its EEPROM:
> the old radio firmware and its network are gone for good, every device
> must be paired again, and this guide takes no backup. Want a way back to
> the vendor's firmware? Take the read-only backup of stage 1
> ([zigate-gateways-backup.md](zigate-gateways-backup.md)) first and follow
> [zigate-gateways.md](zigate-gateways.md) instead. A gateway that worked as
> a router (Lumi-Router) stops routing for its old network.

> **The network in the hub.** After the flash the radio stores no network:
> Devices › Network › **Create network**. To replace a network later:
> Settings › New network, type `RESET`, **Back up and reset**, confirm (the
> page saves a backup first and sends the token of the network it shows; a
> network that changed meanwhile is refused). A radio that holds a network
> it does not run asks you to type `ERASE` instead.

**Status: the released hub 0.7.6; neither gateway has run it.** One
JN5169 module without a front end ran an earlier `JN5169_M00_ETSI` image
with this hub (the hub on macOS): the session, a backup with keys, joins,
interviews, a mains plug and sleepy remotes, a night soak. The images in
this kit add fixes for other ZiGate hosts and for another firmware's
network in the EEPROM. The kit's `JN5169_M00_ETSI` image then ran on the
same module, flashed over its stored network: the network kept, remotes,
Zigbee2MQTT and ZHA's zigpy-zigate on it. The `ZHWG11LM_SKY66112` image has
not run on hardware. Not tested: any
OpenLumi gateway, `jn516x-tool` on real hardware (it ran against a
simulated bootloader only), the RF output (the limits are the variant
tables').

## Kit

Download `zigbee-rs-jn5169-gateways-flash-0.7.6-rc2.zip` from the
[Hub NCP 1.0 rc2 pre-release](https://github.com/faronov/zigate-jn5169-firmware/releases/tag/hub-ncp-1.0-rc2)
and unpack it. It holds:

| File | What |
|---|---|
| `zigbee-rs-hub-<version>-linux-armv7` | the hub: the official release binary (static, musl, armv7 hard-float, 7.0 MB), as published with its signature |
| `jn516x-tool-linux-armv7` | flashes the radio (and reads it: `info`); static, 3.5 MB; from [hwlab](https://github.com/faronov/hwlab) commit `b7de0e7` (`cmd/jn516x-tool`), sha256 `3e3443eca40e55fa05d03973225bc27cce83f2ad2f0a8bc7e95c910479e6af2b` |
| `jn5169-hub-ncp-DGNWG05LM-JN5169_M00_ETSI.bin` | the DGNWG05LM's image (JN5169 without a front end, +8 dBm, ETSI) |
| `jn5169-hub-ncp-ZHWG11LM-ZHWG11LM_SKY66112.bin` | the ZHWG11LM's image (SKY66112 front end on, its limits) |
| `zigate-gateways-flash.md`, `.ru.md` | this guide |
| `LICENSES.md`, `LICENSE-APACHE`, `LICENSE-MIT` (the hub), `LICENSE-MIT-hwlab` (the tool) | the licenses of these files |
| `THIRD-PARTY-NOTICES.md`, `COPYRIGHT-library.html` | the license and notice texts of everything inside them (crates, Go modules, musl, the Rust standard library, the firmware's sources) |
| `SHA256SUMS` | checksums |

Only these two gateways. **Never cross the images:** the ZHWG11LM image
drives front-end lines a DGNWG05LM does not have; the other image leaves the
ZHWG11LM's front end off (the radio deaf and mute). The tool refuses the
wrong one for the board, and each flash command checks the board first.

**Time:** about 30 minutes in all; the flash itself takes a minute or two
(an estimate: it ran against a simulated bootloader only).

## Before you start

- `ls -l /usr/share/iot/FlashProgrammerExtension_JN5169.bin`: present
  (OpenLumi package `jntools`; the tool erases the EEPROM with it).
- Room: `free -m` (the hub took 7–10 MB of RAM), `df -h /overlay` (7.0 MB
  plus about 6 MB of data).
- **Check the kit on your computer** (`sha256sum -c SHA256SUMS`; macOS:
  `shasum -a 256 -c SHA256SUMS`), then copy the hub, the tool, your board's
  image and `SHA256SUMS` (OpenWrt's Dropbear has no SFTP, hence `-O`):

  ```sh
  scp -O zigbee-rs-hub-*-linux-armv7 jn516x-tool-linux-armv7 jn5169-hub-ncp-BOARD-*.bin SHA256SUMS root@GATEWAY:/tmp/
  ```

  On the gateway, check the hub and the tool again and make them
  executable (the image is checked by `flash` itself, against the digest
  in its command):

  ```sh
  cd /tmp && grep -E ' (zigbee-rs-hub-.*-linux-armv7|jn516x-tool-linux-armv7)$' SHA256SUMS | sha256sum -c - && chmod +x zigbee-rs-hub-*-linux-armv7 jn516x-tool-linux-armv7
  ```

  Both lines must say `OK`; otherwise copy again.

## Stop the radio's services

First record **once** which services were running and which start at boot
(the record goes to `/root`, which survives a restart; the block does
nothing when a complete record exists):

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

It prints the record: each line a service, whether it was running, whether
it was enabled, and `# complete` last. It is written to a temporary file
and renamed only when every query succeeded, so a cut or a failing query
never leaves a partial record as the first one. `NO RECORD`: run the block
again; nothing was stopped. Only then stop the Zigbee services and keep
them from starting, and look for what still holds the port (the stop line
does nothing without a complete record):

```sh
grep -qx '# complete' /root/zrh-services && for s in zigbee2mqtt zesp32; do [ -x /etc/init.d/$s ] && { /etc/init.d/$s stop; /etc/init.d/$s disable; }; done
for f in /proc/[0-9]*/fd/*; do [ "$(readlink $f)" = /dev/ttymxc1 ] && p=${f#/proc/} && echo "PID ${p%%/*}: $(tr '\0' ' ' < /proc/${p%%/*}/cmdline)"; done
```

The last line must print nothing. Only if it names Home Assistant (`hass`,
or `python3` with `homeassistant`), ZHA uses the radio: remove the ZHA
integration and restart Home Assistant, or
`grep -qx '# complete' /root/zrh-services && { /etc/init.d/homeassistant stop; /etc/init.d/homeassistant disable; }`; then
run the check line again. Anything else it names: stop here. To give up
before the flash, put every noted service back as it was:

```sh
grep -qx '# complete' /root/zrh-services && while read s r e; do [ "$s" = "#" ] && continue; if [ "$e" = yes ]; then /etc/init.d/$s enable; else /etc/init.d/$s disable; fi; [ "$r" = yes ] && /etc/init.d/$s start; done < /root/zrh-services
```

## Look first

```sh
/tmp/jn516x-tool-linux-armv7 info
```

It names the chip (JN5169), its MAC, whether it is read-protected, and
the application. It changes nothing. Keep its output for the report.

## Flash: Xiaomi DGNWG05LM

```sh
cat /tmp/sysinfo/board_name      # must print xiaomi,dgnwg05lm: else stop here
/tmp/jn516x-tool-linux-armv7 flash --no-backup --sha256 a9082f2a5a4bde4c858173a0167a7a692817671c8ff1a3195b5440c3c9c7ce38 /tmp/jn5169-hub-ncp-DGNWG05LM-JN5169_M00_ETSI.bin
```

## Flash: Aqara ZHWG11LM

```sh
cat /tmp/sysinfo/board_name      # must print aqara,zhwg11lm: else stop here
/tmp/jn516x-tool-linux-armv7 flash --no-backup --sha256 cf58895662892e904f49ced00b5b41b396a81077f78dcfa5d610453a0b4aa145 /tmp/jn5169-hub-ncp-ZHWG11LM-ZHWG11LM_SKY66112.bin
```

## What the flash does, success and failure

Before it changes anything the tool checks the image (its SHA-256, complete
by its own header, built for this chip), the board against the image's
radio settings, and that the EEPROM can be reached. Then it erases the
whole flash and the EEPROM, writes the image with its boot header last,
reads it back, resets the chip and asks the new firmware for its version.

- **Success**: `flashed … EEPROM erased; image read back equal` and `the new
  firmware answers: version 3.23`. A read-protected radio cannot be read
  back: the line ends `NOT read back (read protected)` instead, and the
  probe below is the only check (it checks the interface and the board's
  RF variant, not the image's bytes).
- **The write ended, but the version question timed out** (`image read
  back equal`, then `the image may not start`): run this board's probe
  (below) first. `"usable": true`: go on. Anything else: run the same flash
  command again; the same again: stop and send the outputs.
- **Refused** (another board, another file, no extension): nothing was
  changed; send the output.
- **Interrupted, an error, or the power lost**: keep the services stopped
  (do not put them back, start nothing on `/dev/ttymxc1`) and run the same
  flash command again until it ends with `image read back equal` (after a
  restart `/tmp` is empty: copy and check the kit as in *Before you start*,
  and check that nothing holds `/dev/ttymxc1`). Whatever an interrupted
  write left on the radio, the next flash erases it whole first.
- **Exit status 5**, `the chip may still be in its bootloader`: the tool
  could not return the chip to its firmware (GPIO): run `info` once more,
  or power the gateway off and on.

The tool needs root, refuses while another process holds `/dev/ttymxc1`,
and runs only OpenLumi's EEPROM extension (sha256 `3a703b62…`). If it
cannot run at all, stop and send its output.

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
   The probe checks the interface, its capabilities and the RF variant,
   not the image's bytes: those the flash's `image read back equal` checked.
   *stock* in `found`: another firmware runs: the flash did not happen;
   run the flash command again. `run --probe again`: the radio did not answer `HUB_INFO` (busy or booting): wait a
   few seconds and ask again.

2. **Install** with the data on persistent storage, and make the API
   token yourself, so that it is never printed:

   ```sh
   cp /tmp/zigbee-rs-hub-*-linux-armv7 /usr/bin/zigbee-rs-hub
   umask 077; mkdir -p /etc/zigbee-rs-hub/data
   [ -s /etc/zigbee-rs-hub/data/token ] || tr -dc a-f0-9 </dev/urandom 2>/dev/null | head -c 24 >/etc/zigbee-rs-hub/data/token
   ```

3. **Run** it once in the foreground (Ctrl-C stops it):

   ```sh
   zigbee-rs-hub --radio /dev/ttymxc1 --backend zigate --data-dir /etc/zigbee-rs-hub/data --matter false
   ```

   Open `http://GATEWAY:8080/` and give the token (`cat
   /etc/zigbee-rs-hub/data/token`). The page is reachable from the whole
   LAN; every request needs the token. Then: Devices › Network › "Create
   network", Permit join, pair a device, its page (interview, entities,
   commands). Stop it with Ctrl-C.

4. **Start it at boot** (procd). It listens on the LAN like the run above,
   with the token; its output goes to the system log, a ring buffer in
   RAM (`logread -e zigbee-rs-hub`):

```sh
cat > /etc/init.d/zigbee-rs-hub <<'EOF'
#!/bin/sh /etc/rc.common
START=99
USE_PROCD=1
start_service() {
	procd_open_instance
	procd_set_param command /usr/bin/zigbee-rs-hub --radio /dev/ttymxc1 --backend zigate --data-dir /etc/zigbee-rs-hub/data --matter false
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
grep -qx /etc/zigbee-rs-hub/ /etc/sysupgrade.conf || echo /etc/zigbee-rs-hub/ >> /etc/sysupgrade.conf
```

It starts at every boot and again after a crash; the last line keeps
the data through a sysupgrade. To keep the page off the LAN, add
`--listen 127.0.0.1` to the command line and open it through
`ssh -L 8080:127.0.0.1:8080 root@GATEWAY`.

5. **Home Assistant** (optional): install the *zigbee-rs hub* integration
   (HACS, custom repository `https://github.com/faronov/ha-zigbee-rs-hub`),
   then Settings › Devices & services › Add integration › zigbee-rs hub:
   the gateway's address, port `8080` and the token.

**Updates.** The hub in this kit is the official 0.7.6 armv7 release
binary; it has the ZiGate backend, and so do the later releases. Its own
update (Settings › Firmware) is off by default: add `--self-update true`
to the command line to turn it on. It downloads the signed release; when
the overlay has no room for two binaries, the new one waits in `/tmp` and
replaces `/usr/bin/zigbee-rs-hub` at the restart (a power cut during that
copy, about a second, leaves no binary: keep the release file at hand).
By hand: `/etc/init.d/zigbee-rs-hub stop`, copy the new release's
`zigbee-rs-hub-<version>-linux-armv7` (checked against its `SHA256SUMS`)
over `/usr/bin/zigbee-rs-hub`, `/etc/init.d/zigbee-rs-hub start`.

## What to send back

- The gateway, the image file, the `info` and `flash` outputs, `free -m`,
  `df -h /overlay`, the `--probe` output.
- The log: the web UI's Diagnostics card (Refresh, then Logs), or with
  the boot script `logread -e zigbee-rs-hub > /tmp/zigbee-rs-hub.log`
  (bounded: the system log's ring). The log has no key and no token (the
  token you made is only read); it has device IEEE addresses. Never send
  the `data` directory or its `token`. More detail only when asked:
  `--log-level debug` (or `trace`: every radio frame) in the boot script,
  so that it stays in the bounded ring.
- What you did, expected and saw, with the time; for a misbehaving
  device, Report device support on its page.

## Leaving the test

There is no way back to the radio's old firmware itself (no backup). To
leave, stop the hub and keep it from starting:

```sh
/etc/init.d/zigbee-rs-hub stop; /etc/init.d/zigbee-rs-hub disable
```

**Back to OpenLumi's ZiGate firmware** (DGNWG05LM only), with OpenLumi's
own tools, as on its Zigbee2MQTT page
([openlumi.github.io](https://openlumi.github.io/zigbee2mqtt.html)): its
ZiGate 3.24 image (checked against its SHA-256 before the flash), then its
persistent data erased (the network of this test is gone; Zigbee2MQTT
forms a new one):

```sh
wget https://github.com/openlumi/ZiGate/releases/download/20260908-0737--4764/ZigbeeNodeControlBridge_JN5169_COORDINATOR_115200.bin -O /tmp/zigate.bin
echo "f27441dcb06a1915444c02a4125c504b076475b9dc13abad8608f7ab2f890ceb  /tmp/zigate.bin" | sha256sum -c - && jnflash /tmp/zigate.bin && jntool erase_pdm
```

The **ZHWG11LM** takes Lumi-Router only (it sets its SKY66112 up; see
OpenLumi's pages), never the ZiGate image, which has no settings for that
front end. Then put the noted services back:

```sh
grep -qx '# complete' /root/zrh-services && while read s r e; do [ "$s" = "#" ] && continue; if [ "$e" = yes ]; then /etc/init.d/$s enable; else /etc/init.d/$s disable; fi; [ "$r" = yes ] && /etc/init.d/$s start; done < /root/zrh-services
```
