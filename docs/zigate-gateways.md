**English** | [Русский](zigate-gateways.ru.md)

# Test kit: the hub on JN5169 gateways

A kit for testers: the Linux hub (static armv7 binary with the ZiGate
backend) and the JN5169 **Hub NCP** coordinator images for i.MX6ULL
gateways running [OpenLumi](https://openlumi.github.io/) (OpenWrt): the
Xiaomi Gateway EU **DGNWG05LM** (`lumi.gateway.mieu01`) and the Aqara Hub
**ZHWG11LM**. The same binary runs on any armv7 Linux with a ZiGate on a
serial port or behind `ser2net` ([zigate-backend.md](zigate-backend.md)).

**Status: test build.** Neither gateway has run it. One JN5169 module
(without PA/LNA, on a USB-UART, the hub on macOS) has run the Hub NCP
image with the hub: the session, adopting the network left in the
EEPROM, a backup with keys, permit join, joins and leaves, interviews
of a plug and two sleepy remotes, ZCL and ZDO requests and reports, the
RESET button, the USB adapter unplugged and plugged in again
([hardware run](zigate-backend.md#hardware-run)). The kit's images
carry the fixes of that run; they have not run on hardware yet.

Contents: [Kit](#kit) · [Which image](#which-image) ·
[Before you start](#before-you-start) · [Flash](#flash) ·
[Run the hub](#run-the-hub) · [What to send back](#what-to-send-back) ·
[Way back](#way-back)

## Kit

| File | What |
|---|---|
| `zigbee-rs-hub-<version>-linux-armv7` | the hub, static (musl), armv7 hard-float; the version ends in `-zigate-test.N` |
| `jn5169-hub-ncp-DGNWG05LM-JN5169_M00_ETSI.bin` | DGNWG05LM (no front end) |
| `jn5169-hub-ncp-ZHWG11LM-ZHWG11LM_SKY66112.bin` | ZHWG11LM (SKY66112 front end) |
| `jn5169-hub-ncp-module-JN5169_M00_ETSI.bin` | a JN5169 module or stick without PA/LNA in the EU (the same image as DGNWG05LM's) |
| `jn5169-hub-ncp-module-LEGACY.bin` | the stock ZiGate's radio settings (the image the hardware run used) |
| `docs/` | this guide, the backend's page and the Linux hub's guide (`linux.md`), English and Russian |
| `SHA256SUMS`, `STATUS.md` | checksums; what was tested |

## Which image

The image sets the radio's TX limits and its front-end (FEM) control
lines for one board. A FEM image on a board without that FEM can drive
lines that are wired to something else; a no-FEM image on a FEM board
leaves the FEM off: the radio is deaf and mute, or overdrives the FEM.

| Board | Radio | Image | Limit |
|---|---|---|---|
| Xiaomi DGNWG05LM | JN5169, no FEM | `…-DGNWG05LM-JN5169_M00_ETSI.bin` | +8 dBm (NXP JN5169-001-M00, ETSI) |
| Aqara ZHWG11LM | JN5169 + SKY66112 | `…-ZHWG11LM-ZHWG11LM_SKY66112.bin` | JN5169 −2 dBm, channel 26 −10 dBm; FEM on |
| ZiGate v1, a JN5169 module without PA/LNA (EU) | JN5169 | `…-module-JN5169_M00_ETSI.bin` | +8 dBm |
| the same, stock ZiGate radio settings | JN5169 | `…-module-LEGACY.bin` | no module limit: the chip's own maximum (+10 dBm); the stock call, NXP's high-power mode of the JN5168-M05 (a module with PA), FEM lines on |
| GTW360 and other armv7 Linux boxes | their own radio (nRF52840, CC2652 in known GTW360 units) | none: use a ZiGate on USB or `ser2net` | |

Another JN5169 board: build the image of its variant
(`docs/RF_MODULE_VARIANTS.md` of
[zigate-jn5169-firmware](https://github.com/faronov/zigate-jn5169-firmware)).

## Before you start

- **OpenLumi** on the gateway, with root over SSH. Both gateways have an
  i.MX6ULL (armv7), 256 MiB RAM and 256 MiB NAND; the JN5169 is on
  `/dev/ttymxc1`. The hub took about 12 MB of RAM with a few devices on
  MIPS routers ([linux.md](linux.md#openwrt-mips-mipsel)); not yet measured
  on these gateways (`free -m`, `top`).
- **Flash space**: the binary (`ls -l`) plus the data directory: 1.2 MB, the
  1 MiB catalog and a 4 MiB OTA store (`ota_store_mb = 0`: none). Keep it on
  persistent storage (`/etc/zigbee-rs-hub/data` on the overlay, or a USB
  stick), never `/tmp` (RAM). `df -h /overlay`.
- **The existing network.** A ZiGate coordinator image keeps its network
  in the JN5169's EEPROM. Flashed without erasing it, the Hub NCP image
  runs that network on: a hub with a new data directory takes it as its
  own, the devices stay joined, and the hub lists the radio's known
  devices; interview each again in the web UI (another program's records
  are not taken over). With `--erasepdm` the network is erased: every
  device must be paired again.
- **The router role goes away.** A gateway running Lumi-Router (a router
  in another coordinator's network) becomes the coordinator of its own
  network: its old network loses that router.
- **No backup of the radio's firmware.** OpenLumi's programmer has no
  read option, and read-protected JN5169 parts refuse reads at all: the
  vendor's original JN5169 firmware may be impossible to restore. The
  way back is a public image ([Way back](#way-back)).

## Flash

1. Stop everything that holds the UART, and keep it stopped across
   reboots (those installed; `ls /etc/init.d`):

   ```sh
   /etc/init.d/zigbee2mqtt stop;   /etc/init.d/zigbee2mqtt disable
   /etc/init.d/zesp32 stop;        /etc/init.d/zesp32 disable
   /etc/init.d/homeassistant stop  # ZHA; or remove its ZiGate integration
   ls -l /proc/[0-9]*/fd 2>/dev/null | grep ttymxc1   # nothing may be listed
   ```

2. Copy the image to `/tmp` and check it:
   `sha256sum /tmp/jn5169-hub-ncp-….bin` against `SHA256SUMS`.

3. Flash with OpenLumi's `jnflash` (package `jntools`):

   ```sh
   jnflash /tmp/jn5169-hub-ncp-DGNWG05LM-JN5169_M00_ETSI.bin              # keeps the network
   jnflash /tmp/jn5169-hub-ncp-DGNWG05LM-JN5169_M00_ETSI.bin --erasepdm   # erases it
   ```

   `jnflash` (a shell script, `PORT` defaults to `/dev/ttymxc1`) holds
   the JN5169's program pin (GPIO 40, MISO) low, pulses its reset (GPIO
   41) into the ROM bootloader, runs `jnprogrammer -s $PORT -f FILE -V 2`
   (38400 Bd, then 1000000 Bd for the write; the flash is erased first),
   then raises GPIO 40 and resets the chip into the new image, also after
   a failed write. `--erasepdm` (`jnprogrammer --eraseeeprom`) erases
   the EEPROM after a successful write. The write is not read back. Use
   `--erasepdm` when the radio ran anything but a ZiGate coordinator
   (Lumi-Router, a vendor image) or for a new network.

4. Check it with the hub (it only reads; nothing is written):

   ```sh
   chmod +x zigbee-rs-hub-*-linux-armv7
   ./zigbee-rs-hub-*-linux-armv7 --radio /dev/ttymxc1 --backend zigate --probe
   ```

   Expected: `"hub_abi": "1.0"`, `"rf_module"` the board's variant
   (`JN5169_M00_ETSI`, `ZHWG11LM_SKY66112` or `LEGACY`), `"found"`
   `ZiGate 3.23 with the Hub NCP ABI 1.0 …`. A `found` that says *stock*
   means the write did not happen. No answer: something still holds the
   port, or the chip waits in its bootloader (flash again).

## Run the hub

```sh
mkdir -p /etc/zigbee-rs-hub/data
cp zigbee-rs-hub-*-linux-armv7 /usr/bin/zigbee-rs-hub
cat > /etc/zigbee-rs-hub/config.toml <<'EOF'
radio = "/dev/ttymxc1"
backend = "zigate"
baud = 115200
data_dir = "/etc/zigbee-rs-hub/data"
log_level = "debug"
matter = false                  # unless you test the Matter bridge
# updates_preset = "small-flash" # a small overlay: nothing downloaded by itself
# ota_store_mb = 0
EOF
zigbee-rs-hub --config /etc/zigbee-rs-hub/config.toml 2>&1 | tee /tmp/hub.log
```

The first start prints the API token (also in
`/etc/zigbee-rs-hub/data/token`). Open `http://<gateway>:8080/`, give the
token, then: the network (the adopted one, or form one on a new radio),
Permit join, pair a device, its page (interview, entities, commands). Keep the
hub's own updates off (`self_update` stays `false`): a release would
replace the test build with one without the ZiGate backend. To start it at
boot, use the procd script of [linux.md](linux.md#openwrt-mips-mipsel)
with this binary.

## What to send back

- The board, the image file, the gateway's OpenLumi version
  (`cat /etc/openwrt_release`) and `free -m`, `df -h /overlay`.
- The `--probe` output and `/tmp/hub.log` (with `log_level = "trace"` it
  also has every radio frame; key frames are shortened, the network key
  is not in it; device IEEE addresses are).
- What you did, what you expected, what happened, with the time.
- The web UI's Diagnostics card (Refresh, then Logs) as text; for a
  device that misbehaves, Report device support on its page.

## Way back

- **OpenLumi's ZiGate firmware 3.24**
  ([`ZigbeeNodeControlBridge_JN5169_COORDINATOR_115200.bin`](https://github.com/openlumi/ZiGate/releases/tag/20260908-0737--4764)),
  for zigbee2mqtt, ZHA or Zesp: `jnflash FILE` keeps the network,
  `jnflash FILE --erasepdm` erases it. The hub's data directory is not
  needed by it.
- **Lumi-Router 26.10.0** (the gateway as a router in another network,
  [releases](https://github.com/igorlistopad/Lumi-Router-JN5169/releases/tag/26.10.0)):
  `LumiRouter-DGNWG05LM.bin` or `LumiRouter-ZHWG11LM.bin`, with
  `--erasepdm`, then join it to the other network.
- The vendor's original radio firmware: only from a backup that could be
  read, which OpenLumi's tools do not make.
