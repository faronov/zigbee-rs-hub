**English** | [Русский](zigate-gateways.ru.md)

# Test kit: the hub on JN5169 gateways

For testers: the Linux hub (one static armv7 binary with the ZiGate
backend) and the JN5169 **Hub NCP** coordinator images for the i.MX6ULL
gateways running [OpenLumi](https://openlumi.github.io/) (OpenWrt):
Xiaomi Gateway EU **DGNWG05LM** (`lumi.gateway.mieu01`) and Aqara Hub
**ZHWG11LM**. Everything below is typed in the gateway's shell (SSH as
root). The same binary runs on any armv7 Linux with a ZiGate on a serial
port or behind `ser2net`.

**Status: test build, not a release; neither gateway has run it.** One
JN5169 module (without PA/LNA, on a USB-UART, the hub on macOS) has run
the Hub NCP image with this hub: the session; adopting the network left
in the EEPROM; a backup with keys; permit join, joins, leaves, rejoins;
interviews of a mains plug and two sleepy remotes; requests queued for
a sleepy remote sent at its next frame; button events of two remotes;
plug toggles from the hub (62–83 ms); the RESET button; the USB adapter
unplugged and plugged in (twice with the fix: a new session within
0.35 s). The images carry three firmware fixes of that run. Not tested:
any OpenLumi gateway, `jnflash` with these images, the RF output (the
limits are the variant tables'), group commands and broadcasts, a night
of traffic. Details: [zigate-backend.md](zigate-backend.md) (Hardware
run) in the hub's repository.

## Kit

| File | What |
|---|---|
| `zigbee-rs-hub-<version>-linux-armv7` | the hub: static (musl), armv7 hard-float, 6.9 MB; the version ends in `-zigate-test.N` |
| `jn5169-hub-ncp-*.bin` | the radio images, named by board (table below) |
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
> without a limit (overdrive). `cat /tmp/sysinfo/board_name` says
> `xiaomi,dgnwg05lm` or `aqara,zhwg11lm`.

## Before you start

- **The existing network.** A ZiGate coordinator image keeps its network
  in the JN5169's EEPROM. Flashed without `--erasepdm`, the Hub NCP image
  runs it on: the hub takes it as its own, the devices stay joined, the
  hub lists them; interview each again in the web UI. With `--erasepdm`
  every device must be paired again; use it when the radio ran anything
  but a ZiGate coordinator (Lumi-Router, a vendor image).
- **The router role goes away**: a gateway running Lumi-Router becomes the
  coordinator of its own network.
- **No backup of the radio's firmware**: OpenLumi's programmer cannot read
  the flash, and read-protected JN5169 parts refuse reads at all. The
  vendor's original radio firmware may be impossible to restore; the way
  back is a public image (below).
- **Room**: `free -m` (the hub took 7–10 MB of RAM with a few devices),
  `df -h /overlay` (the binary 6.9 MB plus about 6 MB of data).

## Steps

1. **Copy** the hub and the board's image (from your computer; OpenWrt's
   Dropbear has no SFTP, hence `-O`):

   ```sh
   scp -O zigbee-rs-hub-*-linux-armv7 jn5169-hub-ncp-DGNWG05LM-JN5169_M00_ETSI.bin root@GATEWAY:/tmp/
   ```

   On the gateway, compare with `SHA256SUMS`: `sha256sum /tmp/zigbee-rs-hub-* /tmp/jn5169-*.bin`.

2. **Stop whatever holds `/dev/ttymxc1`** (those installed:
   `ls /etc/init.d`), and keep it from starting at boot:

   ```sh
   /etc/init.d/zigbee2mqtt stop; /etc/init.d/zigbee2mqtt disable
   /etc/init.d/zesp32 stop;      /etc/init.d/zesp32 disable
   /etc/init.d/homeassistant stop   # ZHA: or remove its ZiGate integration
   for f in /proc/[0-9]*/fd/*; do [ "$(readlink $f)" = /dev/ttymxc1 ] && echo $f; done
   ```

   The last line must print nothing (it names `/proc/PID/fd/N` of a
   holder).

3. **Flash** with OpenLumi's `jnflash` (package `jntools`, in the
   gateways' images):

   ```sh
   jnflash /tmp/jn5169-hub-ncp-DGNWG05LM-JN5169_M00_ETSI.bin              # keeps the network
   jnflash /tmp/jn5169-hub-ncp-DGNWG05LM-JN5169_M00_ETSI.bin --erasepdm   # erases it
   ```

   `jnflash` uses `/dev/ttymxc1` (`PORT=` to change it), holds the
   JN5169's program pin (GPIO 40) low, pulses its reset (GPIO 41), writes
   with `jnprogrammer` (the flash is erased first), and resets the chip
   into the new image, also after a failed write. `--erasepdm` erases the
   EEPROM after a successful write. Nothing is read back.

4. **Check** (read only):

   ```sh
   chmod +x /tmp/zigbee-rs-hub-*-linux-armv7
   /tmp/zigbee-rs-hub-*-linux-armv7 --radio /dev/ttymxc1 --backend zigate --probe
   ```

   Expected: `"hub_abi": "1.0"`, `"rf_module": "JN5169_M00_ETSI"` (or
   `"ZHWG11LM_SKY66112"`), `"found": "ZiGate 3.23 with the Hub NCP ABI 1.0 …"`.
   *stock* in `found`: the write did not happen. No answer: something
   still holds the port, or the chip waits in its bootloader (flash again).

5. **Run** it in the foreground, with its data on persistent storage:

   ```sh
   cp /tmp/zigbee-rs-hub-*-linux-armv7 /usr/bin/zigbee-rs-hub
   mkdir -p /etc/zigbee-rs-hub/data
   zigbee-rs-hub --radio /dev/ttymxc1 --backend zigate --data-dir /etc/zigbee-rs-hub/data \
     --matter false --log-level debug 2>&1 | tee /tmp/hub.log
   ```

   It prints the API token at the first start (also in
   `/etc/zigbee-rs-hub/data/token`). Ctrl-C stops it.

6. **Open** `http://GATEWAY:8080/`, give the token, then: the network
   (the adopted one, or form one), Permit join, pair a device, its page
   (interview, entities, commands).

Optional, **start at boot** (procd; output in `logread -e zigbee-rs-hub`):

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

- The gateway, the image file, `cat /etc/openwrt_release`, `free -m`,
  `df -h /overlay`, the `--probe` output.
- `/tmp/hub.log` (or `logread -e zigbee-rs-hub`); `--log-level trace`
  adds every radio frame. Key frames are shortened and the network key is
  not in the log; device IEEE addresses are.
- What you did, expected and saw, with the time; the web UI's Diagnostics
  card (Refresh, then Logs); for a misbehaving device, Report device
  support on its page.

## Way back

Stop the hub first (Ctrl-C, or `/etc/init.d/zigbee-rs-hub disable` and
`stop`).

- **OpenLumi's ZiGate firmware 3.24**
  ([`ZigbeeNodeControlBridge_JN5169_COORDINATOR_115200.bin`](https://github.com/openlumi/ZiGate/releases/tag/20260908-0737--4764))
  for zigbee2mqtt, ZHA or Zesp: `jnflash FILE` (keeps the network) or
  `jnflash FILE --erasepdm`.
- **Lumi-Router 26.10.0**
  ([releases](https://github.com/igorlistopad/Lumi-Router-JN5169/releases/tag/26.10.0)):
  `LumiRouter-DGNWG05LM.bin` or `LumiRouter-ZHWG11LM.bin` with
  `--erasepdm`, then join it to the other network.
- The vendor's original radio firmware: only from a backup that could be
  read, which OpenLumi's tools do not make.
