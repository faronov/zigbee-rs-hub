**English** | [Русский](linux.ru.md)

# zigbee-rs-hub on Linux

`zigbee-rs-hub` is the hub application of the ESP hubs as a Linux daemon:
the same device engine, web UI, WebSocket API (the Home Assistant
integration's), MQTT bridge, Matter bridge ([below](#matter-bridge)),
automations, catalog and backups, with the
radio on a local serial port or behind a serial-over-TCP bridge on the
LAN. It is one static binary (`firmware/linux`), a container image and a
Home Assistant add-on, available from hub 0.5.0 (the first release with
them).

| Package | Where |
|---|---|
| Static binaries (musl, no dependencies) | the hub release's assets: `zigbee-rs-hub-<version>-linux-<arch>`, checked by `SHA256SUMS` |
| Container image (linux/amd64, linux/arm64, linux/arm/v7) | `ghcr.io/faronov/zigbee-rs-hub:<version>`, `:latest` |
| Home Assistant add-on | [faronov/ha-addons](https://github.com/faronov/ha-addons) |
| OpenWrt (from hub 0.7.12) | [Signed feeds and setup](https://github.com/faronov/openwrt-zigbee-rs-hub#readme): `opkg` before OpenWrt 25.12, `apk` from 25.12. Set the radio and enable the hub in `/etc/config/zigbee-rs-hub`. |

| Architecture | Binary | Image | Typical host |
|---|---|---|---|
| `x86_64` | yes | `linux/amd64` | PC, NAS, VM |
| `aarch64` | yes | `linux/arm64` | Raspberry Pi 3/4/5 (64-bit OS), Home Assistant Green/Yellow |
| `armv6` | from the first release after 0.7.12 (hard-float, VFPv2) | no | original Raspberry Pi Zero, Zero W and Pi 1 (ARM1176) |
| `armv7` | yes | `linux/arm/v7` | Raspberry Pi 2/3 (32-bit OS) |
| `mips`, `mipsel` | yes, best effort (soft-float, without `--radio sim`; a release has them when their nightly build succeeded) | no | OpenWrt routers with 64 MB+ RAM (below) |

## Radios

| Radio | Chip, firmware | `radio` | `backend` | `baud`, `flow`, `reset` |
|---|---|---|---|---|
| SONOFF ZBDongle-E | EFR32MG21, EmberZNet 6.7+ (EZSP 8+) | `/dev/serial/by-id/usb-ITead_Sonoff_Zigbee_3.0_USB_Dongle_Plus_V2_…` | `ezsp` (or `auto`) | 115200, `xonxoff`, optional `dtr-rts` |
| Home Assistant Connect ZBT-1 (SkyConnect) | EFR32MG21, EmberZNet 6.7+ (EZSP 8+) | `/dev/serial/by-id/usb-Nabu_Casa_…` | `ezsp` (or `auto`) | 115200, `rtscts` |
| SMLIGHT SLZB-06M, SLZB-06MG24 (and other EmberZNet bridges: XZG/ZigStar, ESPHome `stream_server`) | EFR32, EmberZNet 6.7+ (EZSP 8+) | `tcp://192.168.1.30:6638` (the bridge's IP address; a `.local` name: below) | `ezsp` (or `auto`) | the bridge's own rate |
| zigbee-rs NCP (EFR32MG24 boards, Silicon Labs BRD4187 through the WSTK VCOM) | ZRHP | `/dev/ttyACM0` | `zrhp` (or `auto`) | 115200, `none` |
| zigbee-rs NCP on the nRF52840 DK (through its J-Link OB's virtual COM port) | nRF52840, ZRHP | `/dev/serial/by-id/usb-SEGGER_J-Link_<serial>-if00` | `zrhp` (or `auto`) | 1000000, `none`; `write_chunk` `auto`: 64-byte writes (below) |
| zigbee-rs NCP on a native-USB nRF52840 board (nice!nano-compatible ProMicro, Nordic nRF52840 Dongle PCA10059) | nRF52840, ZRHP; run on a ProMicro with NCP 0.1.11 and hub 0.7.3 (2026-12-22); the PCA10059 on the ESP32-S31 hub's USB port | `/dev/serial/by-id/usb-Zigbee-RS_nRF52840-ProMicro-NCP_<serial>-if00` (ProMicro) | `zrhp` (or `auto`) | 115200 (USB CDC ignores the rate), `none`; port permissions: [Serial ports](#serial-ports) |
| SONOFF ZBDongle-P (and other TI sticks) | TI CC2652P/P7, CC1352P, Z-Stack 3.x.0 coordinator (ZNP) | `/dev/serial/by-id/usb-ITead_Sonoff_Zigbee_3.0_USB_Dongle_Plus_…` | `znp` (or `auto`) | 115200, `none`, `dtr-rts` recommended; **experimental** ([docs/znp-backend.md](znp-backend.md): run on one ZBDongle-P) |
| SMLIGHT SLZB-06, -06P7, UZG-01, HamGeek HMG-01 Plus (TI radios behind a TCP bridge) | TI CC2652P/P7, Z-Stack 3.x.0 | `tcp://…:6638` | `znp` (or `auto`) | the bridge's own rate; **experimental** (host tests and a CC2652P stick behind a local bridge; not run on these boards yet) |
| ZiGate v1, PiZiGate, ZiGate Ethernet (`ser2net`) | NXP JN5169, the **Hub NCP ABI image** of zigate-jn5169-firmware (not the stock 3.1e/3.21) | `/dev/ttyUSB0`, `/dev/ttyAMA0` or `tcp://…` | `zigate` only (never `auto`) | 115200, `none`, `reset` `none`; **experimental**, run on one JN5169 module ([docs/zigate-backend.md](zigate-backend.md): flashing, limitations, HIL checklist) |

`auto` asks the radio at every start: the EmberZNet probe (an ASH reset and
the version), the zigbee-rs probe (a ZRHP link handshake), then the
Z-Stack probe (MT `SYS_PING`, `SYS_VERSION`, `SYS_GET_EXTADDR`, at the
configured rate: 115200 for Z-Stack); none writes anything to the radio,
and none touches DTR or RTS (with `reset = "dtr-rts"` the radio is reset
once before them; Z-Stack is then given the 4 s it takes to boot). The
backend that answered is kept in `ncp.json` and asked first the next time.
EmberZNet older than 6.7 (EZSP before 8, the legacy frame format) is
refused: update the radio with the vendor's flasher. EZSP 19 (EmberZNet
9.1.0), EZSP 13 (7.4.x) and EZSP 9 (EmberZNet 7.1.1 on a ZBT-1, on macOS and on the
ESP32-S31's USB port: a held network, a backup and a restore, sleepy
devices' polls) are verified on hardware; the other versions run from the
SDK sources and the simulator, and a session on any other version
logs that it is not yet verified on hardware
(docs/ezsp-backend.md "Versions"). A Z-Stack radio is reported with its
`SYS_VERSION` (product, build, MT version and transport: `hub/info`
`ncp_fw`, `hub/system` `radio.detection.identity`); the ZNP backend runs
Z-Stack 3.x.0 only (Z-Stack 1.2 and 3.0.x of CC2530/CC2531 sticks are
found and refused). For a Z-Stack stick `reset = "dtr-rts"` is
recommended: its RTS pulses RESET with DTR, the ROM bootloader's pin,
released, as zigpy-znp and Zigbee2MQTT do.

`--probe` asks the radio the same way and prints what answered as JSON,
then exits (status 0, or 1 when nothing answered); nothing is written to
the radio or the data directory, and the hub is not started (stop a
running daemon first: a radio has one client):

```sh
$ zigbee-rs-hub --radio tcp://192.168.1.31:6638 --probe
{
  "backend": "znp",
  "firmware": "Z-Stack 3.x.0 20250321 (MT 2.7.1, transport 2)",
  "found": "TI Z-Stack NCP, Z-Stack 3.x.0 20250321 (MT 2.7.1, transport 2), IEEE 00124b00xxxxxxxx",
  "ieee": "00124b00xxxxxxxx",
  "probes": [{"error": "no EZSP answer: …", "probe": "ezsp"}, {"error": "no ZRHP session", "probe": "zrhp"}, {"error": null, "probe": "znp"}],
  "radio": "tcp://192.168.1.31:6638",
  "version": {"maint": 1, "major": 2, "minor": 7, "product": 1, "product_name": "Z-Stack 3.x.0", "revision": 20250321, "transport": 2}
}
```

`hubctl (--serial PATH | --tcp HOST[:PORT]) probe` does the same from a
desktop.

**nRF52840 DK (SEGGER J-Link VCOM).** The DK's on-board J-Link OB carries
the zigbee-rs NCP's UART (1 000 000 Bd, no flow control, `backend =
"zrhp"`) as a USB virtual COM port. While the J-Link's mass-storage
interface (its `JLINK` drive) is enabled, it corrupts or drops
host-to-target USB transfers longer than one 64-byte packet, so a frame
to the radio of more than 64 bytes (APS data with a larger payload, a
backup restore, an install code) can be lost. `write_chunk = "auto"`, the
default, finds a J-Link VCOM by its `/dev/serial/by-id/usb-SEGGER_J-Link_…`
name or by the USB vendor ID 0x1366 in sysfs (also in a container without
`/dev/serial`) and writes frames 64 bytes at a time, one write each (Linux
sends each write as its own USB transfer); the start log says so (`radio:
… write chunk 64 B (SEGGER J-Link VCOM, auto)`) and `--check-config`
shows what `auto` picks. Or disable the mass-storage interface once with
J-Link Commander and set `write_chunk = 0` for whole-frame writes:
`JLinkExe -device NRF52840_XXAA -if SWD -speed 4000 -autoconnect 1 -SelectEmuBySN <serial>`,
then `MSDDisable`, then power-cycle the board (`MSDEnable` turns it back
on).

A remote radio (`tcp://…`) is the ESP hubs' remote radio
([docs/remote-radio.md](remote-radio.md), the `hub-link` crate): the same
reconnects (at once after a connection that lasted 30 s with valid frames,
else after 0.5, 1, 2 … 10 s), TCP keepalive (5 s, 3 probes 2 s apart),
the same status (`hub/info` `radio`, `network/info` `radio`,
`network/diagnostics`, `hub/system` `radio`) and its warnings: protocol
errors on the stream, or a bridge that ends five connections in a row at
once (another client holds its only slot). A serial-over-TCP bridge takes
one client: stop Zigbee2MQTT or ZHA on it first. There is no hardware reset
over TCP (the backends reset the radio in software: Z-Stack with
`SYS_RESET_REQ`), and Wi-Fi bridges are less reliable than Ethernet ones.
Z-Stack has no link layer of its own: after each new connection the hub
checks that the radio kept its session (a Z-Stack that restarted while the
bridge was away gets a new one). EmberZNet starts a new session (an ASH
reset) after each new connection: another radio behind the bridge is
verified as at a start, and nothing checked before it runs on it. The radio is this configuration's: the
web UI has no Zigbee radio card here and `hub/radio/set` is refused
(`hub/radio` reports what runs).

**Your network and the hub's records:** as on the ESP hubs, a radio that
runs another network (one Zigbee2MQTT formed on that bridge, another
stick) does not get the hub's records: ZRHP reports `ownership: mismatch`,
EZSP and ZNP keep the records closed (`registry` `foreign` or
`unverified`), automations and device changes are refused
(`registry_read_only`) and no device traffic goes out, until you restore
the hub's network onto it (`network/restore`), take its network over
(`network/import`) or, on EmberZNet and Z-Stack, adopt or clear the
records (remote-radio.md, "Your network and the hub's records").
EmberZNet goes further: a network the hub's records do not own is not
even started (a fresh hub included). It stays off the air, `network/info`
`held` shows its channel and child count, and `network/adopt` (`confirm`
`"ADOPT"`, Settings › Network › *Adopt network*) starts it as the hub's,
`network/reset` replaces it (docs/ezsp-backend.md "Stored networks").

Name a bridge by its IP address (give it a DHCP reservation). A
`….local` name (`tcp://slzb-06m.local:6638`) works where something answers
it: the static binary has no NSS (no nss-mdns, no Avahi), so the daemon
asks the system's resolver (`/etc/resolv.conf`), then the name itself with
a multicast DNS query on every interface. On a host's network that finds
the bridge; in the Home Assistant add-on the Supervisor's DNS answers
`.local` names (through the host's systemd-resolved on Home Assistant
OS); in a container on a bridge network (Docker's default) neither
reaches the LAN: use the address, or `--network host`.

## Install the binary (systemd)

Choose a release with the binary for your CPU. On the original Pi Zero,
Zero W and Pi 1 use `armv6`, not `armv7`. The ARMv6 build runs in CI on
an emulated ARM1176; it has not been tested on a physical Pi.

```sh
v=0.7.11 arch=aarch64   # example; set the version and architecture from the release
base=https://github.com/faronov/zigbee-rs-hub/releases/download/hub-v$v
curl -LO $base/zigbee-rs-hub-$v-linux-$arch -LO $base/SHA256SUMS
sha256sum --ignore-missing -c SHA256SUMS
sudo install -m 755 zigbee-rs-hub-$v-linux-$arch /usr/local/bin/zigbee-rs-hub
```

From `firmware/linux/dist/` of the source: the unit, a configuration to
edit and udev rules:

```sh
sudo install -m 644 zigbee-rs-hub.service /etc/systemd/system/
sudo install -d /etc/zigbee-rs-hub
sudo install -m 644 config.example.toml /etc/zigbee-rs-hub/config.toml
sudoedit /etc/zigbee-rs-hub/config.toml        # radio, backend, flow
sudo systemctl daemon-reload
sudo systemctl enable --now zigbee-rs-hub
journalctl -u zigbee-rs-hub -f                  # the API token is printed at the first start
```

The unit runs the daemon as a dynamic user in the `dialout` group (the
group of serial ports on Debian, Ubuntu and Raspberry Pi OS; `uucp` on
Arch: change `SupplementaryGroups`), with its data in
`/var/lib/zigbee-rs-hub` and the rest of the system read-only. Run by hand,
a user needs the group too: `sudo usermod -aG dialout $USER`, then log in
again.

### Serial ports

Name the radio by `/dev/serial/by-id/…`, not `/dev/ttyUSB0`: the number
changes with the order adapters are found. `ls -l /dev/serial/by-id/`
lists them. `firmware/linux/dist/99-zigbee-rs-hub.rules` (to
`/etc/udev/rules.d/`) gives the common adapters the `dialout` group and a
short `/dev/zigbee` name; `udevadm info -q property /dev/ttyUSB0` shows an
adapter's vendor and product IDs. The rules have no entry for a zigbee-rs
NCP on native USB (`/dev/ttyACM*`): its port keeps the distribution's group
(usually `dialout`) or the one your own udev rule sets, and the hub's user
must be in that group (`stat -Lc '%G %a' /dev/serial/by-id/…` shows it).

ModemManager probes new serial ports and can hold a Zigbee adapter for
seconds; disable it (`systemctl disable --now ModemManager`) or exclude the
adapter (`ENV{ID_MM_DEVICE_IGNORE}="1"` in the udev rule).

### OpenWrt (mips, mipsel)

Rust's MIPS targets are tier 3 (no prebuilt standard library): the release
builds them, best effort (a failed build leaves them out of that release
and nothing else), with a pinned nightly and `-Zbuild-std`, soft-float, statically
linked with musl (not position-independent), as OpenWrt's userland is (MIPS32r2: `ath79`, `ramips`;
CI runs them under QEMU, not yet on a router). The daemon takes about
12 MB of RAM with a few devices, so a router with 64 MB or more; the binary
is about 7 MB (2 MB of it the Matter bridge), the data directory 1.2 MB plus the OTA store
(`ota_store_mb = 0` leaves it out). The Matter bridge runs on `br-lan`
(`matter_interface` for another LAN bridge), never on the WAN. The MIPS builds have no `--radio sim`
and no HTTPS client: they download nothing themselves, the catalog included
([#364](https://github.com/faronov/zigbee-rs-hub/issues/364); the web UI or
Home Assistant fetch it). Keep the data directory on persistent storage
(`/etc/zigbee-rs-hub` or a USB stick, not `/tmp`), and use a USB serial
adapter the kernel has a driver for (`kmod-usb-serial-cp210x`,
`kmod-usb-serial-ch341`, `kmod-usb-acm`) or a TCP radio. A router with a
few megabytes of flash: [OpenWrt with little flash](#openwrt-with-little-flash).
A procd init script (`/etc/init.d/zigbee-rs-hub`, then
`/etc/init.d/zigbee-rs-hub enable && /etc/init.d/zigbee-rs-hub start`):

```sh
#!/bin/sh /etc/rc.common
START=99
USE_PROCD=1
start_service() {
    procd_open_instance
    procd_set_param command /usr/bin/zigbee-rs-hub --config /etc/zigbee-rs-hub/config.toml --data-dir /etc/zigbee-rs-hub/data
    # Started again when it exits (a lost radio, a failed restart).
    procd_set_param respawn 3600 5 0
    # Time to save the data at a stop (procd's default is 5 s).
    procd_set_param term_timeout 75
    procd_set_param stderr 1
    procd_close_instance
}
```

## Docker

```sh
radio=/dev/serial/by-id/usb-ITead_Sonoff_Zigbee_3.0_USB_Dongle_Plus_V2_…
docker run -d --name zigbee-rs-hub --restart unless-stopped \
  --user 1000:1000 --group-add "$(stat -Lc %g "$radio")" \
  -p 8080:8080 -v zigbee-rs-hub:/data \
  --device "$radio":/dev/zigbee \
  ghcr.io/faronov/zigbee-rs-hub --radio /dev/zigbee --backend ezsp --flow xonxoff
docker logs zigbee-rs-hub 2>&1 | grep "API token"
```

A TCP radio needs no device: `--radio tcp://192.168.1.30:6638`. Options
also go in as environment variables (`-e ZRH_RADIO=…`). The data are in the
volume (`/data`). The Matter bridge needs the host's network instead of
`-p` (`--network host`: its mDNS multicast does not cross Docker's bridge
network; [Matter bridge](#matter-bridge)); without it, turn it off
(`-e ZRH_MATTER=false`).

**User and device permissions.** Without `--user` the container runs as
root (as the Home Assistant add-on does); `--user 1000:1000` runs the hub
as an unprivileged user. The device node `--device` creates keeps the
host's owner, group and mode (`root:dialout 0660` on most distributions),
so that user needs the node's group: `--group-add` with its number (`stat
-Lc %g` above; `--group-add dialout` names the image's group, 20, which
matches Debian, Ubuntu and Raspberry Pi OS only). A new named volume takes
the image's `/data` (owner 1000, mode 0700); a bind mount (`-v
/srv/zigbee-rs-hub:/data`) needs `chown 1000:1000` first. Choose the user
before the first start: files a root container wrote are root's.

**Stopping:** at a stop the hub saves its data, which takes a moment on a
slow disk or SD card; it waits up to 60 s for that. Docker kills a container
after 10 s: give it more with `--stop-timeout 75` at `docker run`
(`stop_grace_period: 75s` in Compose).

**An adapter unplugged:** the hub opens the device again when it is back;
the container's device node may be stale after a replug (another device
number), so the hub exits after `exit_on_radio_loss` (60 s) and Docker
starts it again (`--restart unless-stopped`), with the device looked up
anew.

## Home Assistant

- **Add-on** ([faronov/ha-addons](https://github.com/faronov/ha-addons);
  amd64 and aarch64, as Home Assistant since 2025.12):
  Settings › Add-ons › Add-on store › ⋮ › Repositories, add
  `https://github.com/faronov/ha-addons`, install *zigbee-rs hub*, pick the
  radio in its configuration. The web UI opens in Home Assistant's sidebar
  (ingress: no token needed there), and the add-on announces the hub to
  Home Assistant through the Supervisor (discovery: service
  `zigbee_rs_hub`, with its address, port and token) once the radio is
  up and the coordinator's IEEE address known (the integration's unique
  ID; 90 s after the start at the latest): the integration
  (0.10.0 or newer) adds it after one confirmation.
- **Integration** ([ha-zigbee-rs-hub](https://github.com/faronov/ha-zigbee-rs-hub)):
  host, port 8080 and the token, as for the ESP hubs.
- **Matter:** the add-on runs on the host's network, so its Matter bridge
  can be added to Home Assistant's Matter integration (Settings › Matter
  in the hub's web UI: the pairing code) as to Apple Home or Google Home.
  Home Assistant's Matter Server needs its test-net DCL option first (the
  bridge's test attestation, [Matter bridge](#matter-bridge)). The add-on's
  `matter: false` turns the bridge off. On the host's network the web UI
  and the API for the network's clients are on the add-on's `port` option
  (8080); the Supervisor's ingress proxy connects to a port the
  Supervisor assigns (`/addons/self/info` `ingress_port`), on which the
  daemon listens too.

## Matter bridge

The hub's Zigbee devices as bridged devices of a Matter node
([matter-bridge.md](matter-bridge.md): the device types, commissioning,
limitations), as on the ESP32-S3 image `zrh-pr2-matter`. On by default in
every build (the MIPS builds too); `matter = false` leaves it out (then
`matter/*` answers `unsupported`), Settings › Matter › Turn off (or
`matter/config/set`) turns it off and on (the daemon restarts). It works
with every backend (ZRHP, EZSP, ZNP): the bridge is a client of the hub's
own API. **Experimental, test attestation** (vendor 0xFFF1): controllers
warn, Home Assistant's Matter Server needs its `enable_test_net_dcl` option
(Settings › Apps › Matter Server › Configuration).

- **Commissioning:** on the network with the setup code (no Bluetooth):
  Settings › Matter shows the pairing code and the QR code (`matter/pairing`;
  the log has them at the start). An uncommissioned bridge is open for
  pairing; "Open pairing" opens it again for another controller for 15
  minutes. "Reset Matter…" (`matter/reset`) removes every controller and
  the endpoint map; Zigbee stays as it is.
- **Network:** UDP `matter_port` (5540) on IPv6 and IPv4 of one interface:
  `matter_interface`, else the host's LAN interface: the default route's
  first (on OpenWrt `br-lan`, whose default route is the WAN), else the
  best of the others (up, with IPv4 and an IPv6 link-local address).
  Never loopback, Docker's bridges (`docker0`, `br-` and 12 hex digits),
  veths, VPN tunnels, or a WAN by its usual name (`wan`, `wan6`,
  `pppoe-*`, `wwan*`, `wwp*`, `rmnet*`, `lte*`) unless `matter_interface`
  names it. On a router whose LAN is not `br-lan`, set `matter_interface`
  to the LAN's interface. Its multicast (mDNS) leaves through that
  interface only. Matter needs IPv6 on the LAN (link-local is enough). A
  firewall lets in UDP `matter_port` and 5353.
- **mDNS:** rs-matter's own responder answers for the bridge's Matter
  services (`_matterc._udp`, `_matter._tcp`) on UDP 5353, beside the host's
  Avahi, systemd-resolved or Home Assistant's zeroconf (the port is shared
  with `SO_REUSEADDR`, each multicast reaches every responder); its host
  name is made of the interface's MAC address, never the host's.
- **Another Matter node on the host** (a second bridge, a Matter controller
  that listens on 5540): `matter_port = 5541`; the port is advertised by
  mDNS.
- **State:** `matter/` in the data directory (below): back it up with the
  rest, or the controllers lose the bridge.


### Home Assistant discovery (Avahi)

The daemon does not offer its API by mDNS itself (only its Matter
bridge answers on UDP 5353, for its Matter services). On a host with Avahi a service file has it offer a
standalone hub's API as the ESP hubs do (`_zigbee-rs-hub._tcp`,
[device-support 15](device-support.md#15-boundary-to-a-home-assistant-integration)),
and Home Assistant offers to add it; Avahi reads the file when it changes.
`/etc/avahi/services/zigbee-rs-hub.service`:

```xml
<?xml version="1.0" standalone="no"?>
<!DOCTYPE service-group SYSTEM "avahi-service.dtd">
<service-group>
  <name replace-wildcards="yes">zrh-%h</name>
  <service>
    <type>_zigbee-rs-hub._tcp</type>
    <port>8080</port>
    <txt-record>id=COORDINATOR_IEEE</txt-record>
    <txt-record>path=/api</txt-record>
  </service>
</service-group>
```

`port` is the daemon's `listen` port; `COORDINATOR_IEEE` its coordinator's
IEEE address (`hub/info` `coordinator_ieee`, or the daemon's log at the
start: `coordinator …`), so that the discovered hub and an entry added by
address are one. Without the `id` line Home Assistant still offers the hub
and takes the ID from it once the token is typed in (the daemon has no
link button). Not for the add-on: the Supervisor's discovery announces it.

## Configuration

Every key can be set in the configuration file (TOML; `.json`: a JSON
object, as the add-on's `/data/options.json`), as an environment variable
`ZRH_<KEY>` and as an option `--<key>` (`_` → `-`). The command line wins
over the environment, the environment over the file; an empty value leaves
a key as it was. The file is `--config FILE` (or `ZRH_CONFIG`), else
`/etc/zigbee-rs-hub/config.toml` when it exists. `--check-config` prints
the result, `--help` all options.

| Key | Default | |
|---|---|---|
| `radio` | (required) | a serial device, `tcp://HOST[:PORT]` (port 6638 by default; IPv6 in brackets), or `sim` |
| `serial_port` | | a serial device, used when `radio` is empty (the add-on's device list) |
| `backend` | `auto` | `auto` (EmberZNet, zigbee-rs, then Z-Stack), `zrhp`, `ezsp`, `znp` (Z-Stack 3.x.0 on a serial port or over TCP; experimental), `zigate` (a ZiGate with the Hub NCP ABI image; experimental, never chosen by `auto`, [docs/zigate-backend.md](zigate-backend.md)) |
| `baud` | 115200 | serial rate; for a TCP radio the bridge's UART rate if known (ZRHP paces its link by it) |
| `flow` | `none` | `none`, `rtscts`, `xonxoff` (EZSP only) |
| `write_chunk` | `auto` | bytes of a frame written to a serial radio at once, one write each: `0` (whole frames) to 4096; `auto` writes 64 to a SEGGER J-Link VCOM (the nRF52840 DK's, Radios) and whole frames to any other port. A set value, `0` included, overrides `auto`; a TCP radio is not affected |
| `reset` | `none` | `dtr-rts`: reset the radio through DTR/RTS (the auto-reset circuit of the SONOFF ZBDongle-E/-P and ESP boards; not with `rtscts`, not over TCP): an EmberZNet radio at every start, before the auto detection's probes, and a zigbee-rs NCP that does not answer; a Z-Stack stick when its host resets it (RTS to RESET, DTR released) |
| `serial_reopen` | `true` | open a serial radio that failed (unplugged) again, with its rate and flow control; `false`: exit at once instead (Behaviour) |
| `exit_on_radio_loss` | 60 | seconds a serial radio may stay lost before the daemon exits with status 1, for systemd, Docker or the Supervisor to start it again; `0` (or `false`): never |
| `data_dir` | `/var/lib/zigbee-rs-hub` | the data directory (`/data` in the image) |
| `listen` | `0.0.0.0` | HTTP bind address, `HOST` or `HOST:PORT` |
| `port` | 8080 | HTTP port: web UI on `/`, WebSocket API on `/api` |
| `token` | generated | the API token; when set, the web UI cannot rotate it |
| `name` | `zigbee-rs-hub <version> (Linux)` | the hub's name (`auth_ok`, `hub/info`) |
| `log_level` | `info` | `error` … `trace` (`-v`, `-vv`) |
| `ota_store_mb` | 4 | the Zigbee device OTA image store, MiB (0: streamed images only) |
| `wifi_channel` | | a Wi-Fi channel nearby (1–14) the energy scan's channel advice avoids |
| `trusted_proxy` | | Home Assistant's ingress proxy (`172.30.32.2`): its WebSocket connections with `X-Ingress-Path` need no token |
| `ha_discovery` | `true` | announce the hub to Home Assistant through the Supervisor (only when it runs the daemon) |
| `catalog_key` | | an extra trusted catalog signing key (Ed25519, 64 hex digits; testing) |
| `matter` | `true` | the Matter bridge ([Matter bridge](#matter-bridge)); `false`: none (`matter/*` answers `unsupported`) |
| `matter_port` | 5540 | the Matter bridge's UDP port |
| `matter_interface` | | the interface the Matter bridge runs on (`eth0`, `br-lan`); by default the host's LAN interface (the default route's; OpenWrt: `br-lan`; never a WAN) |
| `updates_preset` | `default` | `small-flash`: every automatic download off (`catalog_updates false`, `ota_images stream`, `ncp_updates manual`); the keys below override it ([Updates and downloads](#updates-and-downloads)) |
| `catalog_updates` | `true` | automatic catalog updates; `false`: by hand only (Catalog › Update) |
| `ota_images` | `store` | Zigbee device OTA images: `store` (kept in `ota.bin`), `stream` (none kept: Home Assistant serves the image while a device downloads it), `off` (no device OTA) |
| `ncp_updates` | `online` | the radio's firmware (a zigbee-rs NCP): `online` (uploads and the hub's own download), `manual` (uploads only), `off` |
| `self_update` | `false` | the hub replaces its own binary ([Self-update](#self-update)); never in a container or for a packaged binary |
| `self_update_unsigned` | `false` | also take an uploaded binary without its signed release statement |
| `self_update_stage_dir` | `/tmp` | where a new binary waits for the restart when the binary's file system has no room for two |
| `space_reserve_kib` | 1024 | free space kept on the data directory's and the binary's file system, KiB … |
| `space_reserve_percent` | 5 | … or this share of it, whichever is larger (at most 64 MiB) ([Free space](#free-space)) |

`--probe` (command line only) asks the radio and prints what answered
(Radios); with `--backend zigate` it asks a ZiGate only (`HUB_INFO` and its
version) and exits 0 only for the Hub NCP ABI image (a refused `HUB_INFO` is
a stock firmware; an unanswered one is reported as unknown, not as stock),
and with `--probe-rf-module M` only when the image reports RF module
variant `M`; `--check-config` prints the configuration; both exit.

`--radio sim` runs a simulated radio (ZRHP, or `--backend ezsp`,
`--backend znp` or `--backend zigate`) to try the hub without hardware; `--sim-devices` adds two plugs and a sensor,
`--sim-z2m-devices` a sensor, a light, a plug and a remote (ZRHP),
`--sim-demo` the ten devices of a demo home (ZRHP).

## Data directory

| File | What | On the ESP hubs |
|---|---|---|
| `journal.bin` | host store: network and its keys, device registry, settings (128 KiB) | the `hubdata` journal |
| `catalog.bin` | definitions catalog and web tools (1 MiB): the full catalog by default, downloaded by the hub itself over HTTPS (pinned roots; not in the MIPS builds, whose catalog the web UI or Home Assistant fetch); Catalog › Mode `on demand` keeps only the devices' definitions | the `hubdata` catalog area |
| `ota.bin` | Zigbee device OTA images (`ota_store_mb`) | the inactive app slot |
| `mqtt.json` | MQTT bridge settings | NVS |
| `token` | the API token (0600) | NVS |
| `ncp.json` | the backend that answered last | NVS |
| `crash.json` | the last panic, until the next start has kept it in the journal (`hub/crash`) | the RTC panic record |
| `matter/` | the Matter bridge: `code` (the setup code), `epmap` (endpoint IDs), `enabled`, `serial`; `kv/` the stack's fabrics, ACLs and sessions (one file per key, replaced atomically) | NVS `matter`, `matter_stack` |
| `updates.json` | the update settings of the web UI (`updates/set`), for the next start | |

The journal and the OTA store are flash images in files (every write
synced), so the journal keeps its power-cut safety; small files are
replaced atomically. Files are created 0600 in a 0700 directory: the
journal holds the network key. A lock keeps a second daemon off the
directory. Back up the network from the web UI or Home Assistant
(`network/backup`), not by copying files of a running hub.

## Updates and downloads

What the hub downloads and writes on its own, each switch in the
configuration (then fixed: the web UI shows it greyed out), else in
Settings › Updates and downloads (`updates/set`, stored in `updates.json`,
in effect from the next start), else its default:

| Switch | Default | Off |
|---|---|---|
| `catalog_updates` | the catalog is checked daily and a newer one installed (by the hub itself, or by the web UI or Home Assistant on the MIPS builds); definitions of new devices fetched | nothing automatic: `catalog/config` refuses to turn `auto_update` and `auto_fetch` on; Catalog › Update still works |
| `ota_images` | `store`: an image Home Assistant or the web UI uploads stays in `ota.bin` (`ota_store_mb`) for every device that needs it | `stream`: no `ota.bin` (one left from before is deleted at the start): Home Assistant serves the image while the device downloads it, nothing is written to the data directory; `off`: no device OTA through the hub |
| `ncp_updates` | `online`: a zigbee-rs NCP is updated by upload or by the hub's own download of a signed release (`ncp/update/online`) | `manual`: uploads only (kept in RAM); `off`: `ncp/update/*` refused |
| `self_update` | off | on: [Self-update](#self-update) |

`updates_preset = "small-flash"` sets the first three to `false`,
`stream` and `manual`: the hub downloads nothing and keeps no images; the
catalog stays the one installed until it is updated by hand. Settings ›
Updates and downloads has the same preset. `hub/system` has the settings in
effect (`updates`) and the data directory's file system (`disk`:
`total_kib`, `available_kib`, `reserve_kib`, `used_by_hub_kib`);
`hub/info` `maintenance` lists `updates`.

### Free space

Before a download or an upload is written (a catalog bank, its web tools,
manifest or shards, a Zigbee device OTA image, the hub's own binary) the
hub checks the file system it goes to (`statvfs`): it needs the file's size
(from the signed manifest, the upload's announced size or the release
statement) plus a reserve, `space_reserve_kib` (1 MiB) or
`space_reserve_percent` (5 %) of the file system, whichever is larger, at
most 64 MiB. Otherwise the request is refused with `insufficient_space`
before anything is written, the message saying what is needed and what is
available (also in the log and, for the hub's own catalog download, in
`catalog/status` `sync.last_error`). The OTA store's file is only created or
grown with room for it; without, the hub streams images.

`catalog.bin` and `ota.bin` are regions of fixed size written in place: on
ext4 that takes no new space, but on a file system that compresses
(OpenWrt's JFFS2 and UBIFS overlays) their erased bytes take almost
nothing and written ones their size, so every byte to be written counts.
Nothing accumulates: a new catalog bank replaces the previous one in its
region, and the previous bank's slot is erased once the new one is active;
a smaller `ota_store_mb` (or `ota_images` `stream`/`off`) shrinks or
deletes `ota.bin` at the next start; downloads go to a temporary file that
is deleted when they fail; small files are replaced atomically.

### Self-update

With `self_update = true` a standalone install updates itself: Settings ›
Firmware checks the newest release (`firmware/check`) and installs it
(`firmware/update`). It is refused (`firmware/status` `allowed: false`,
`why_not`) in a container or the Home Assistant add-on (update the image),
when the binary belongs to a package (opkg, apk, dpkg: update the package)
and when its directory is not writable by the hub's user.

1. The hub (builds with HTTPS) reads the release's `release-manifest.json`
   and checks its signature with the release keys compiled into the
   running binary ([release-signing.md](release-signing.md)); a release
   without a signature (a development build) is not installed. It must be
   newer than the running one (the same only with `reinstall`, an older
   one only with `downgrade`).
2. The binary for this architecture (`zigbee-rs-hub-<version>-linux-<arch>`)
   is checked against its signed statement in `image-signatures.json`
   (repository, tag, name, size, SHA-256) while it downloads, and must be
   an ELF executable for this machine.
3. With room for the new binary and the reserve next to the old one, it
   goes to a temporary file there, synced, then renamed over the binary;
   the old binary stays as `<binary>.bak` (a hard link) when there is room
   for both. Without room for two but with room once the old one is gone
   (an OpenWrt overlay), it is staged in `self_update_stage_dir` (`/tmp`,
   RAM) and installed at the restart: the new binary, started from there,
   removes the old one, copies itself into its place and starts it. A
   power cut during that copy (about a second) leaves no binary: keep the
   release's file at hand on such a router. No other local user can swap
   the file meanwhile: the binary's directory must be writable by the
   hub's user only (else the update is refused), temporary files are
   created new and never through a symlink, a staged copy lives in a
   private directory made fresh under the stage directory (0700; the stage
   directory must be sticky when others may write it, as `/tmp` is), and
   the open file is checked again (owner, mode, size, SHA-256) before it is
   renamed into place, run (from its open descriptor) and installed.
4. The hub restarts: it `exec`s itself, keeping its PID, so systemd and
   procd see no restart; if that fails it exits, and the service manager
   (`Restart=on-failure`, procd's `respawn`) starts the new binary.

An upload (`firmware/begin`, `chunk`, `end`, then `hub/reboot`; the MIPS
builds, which download nothing) needs the binary's release statement
(`release`, as on the ESP hubs: copy it from `image-signatures.json`);
without it only with `self_update_unsigned = true` (`unauthenticated`).
Home Assistant's update entity does the same (integration 0.13.0 or newer). A package, the container image or the add-on is updated
as before.

### OpenWrt with little flash

The binary (about 7 MB with the Matter bridge) usually fits a router with 16 MB of flash, but the
overlay's free space is small and shared with the system. Suggested:

```toml
# /etc/zigbee-rs-hub/config.toml
radio = "/dev/ttyUSB0"
updates_preset = "small-flash"   # catalog by hand, device images streamed, radio firmware by upload
ota_store_mb = 0
space_reserve_kib = 1024         # what stays free on the overlay
# self_update = true             # only for a binary you installed yourself (not an opkg/apk package)
```

- Keep the data directory on the overlay (`/etc/zigbee-rs-hub/data`) or a
  USB stick; `/tmp` is RAM and lost at every reboot.
- `df -h /overlay` and Settings › Updates and downloads (`disk`) show what
  is left; the hub refuses what does not fit rather than filling it.
- With `self_update`, a new binary that does not fit next to the old one
  is staged in `/tmp` (the router needs RAM for a second binary, about 7 MB)
  and installed at the restart.

## Behaviour

- **Signals:** SIGTERM and SIGINT stop the daemon after the registry is
  saved and the radio session closed; SIGHUP restarts it in place (the
  configuration is read again), as `hub/reboot` (the web UI's Reboot) does.
  It waits up to 60 s for the data to be saved, and logs an error when it
  stops without that. The service manager must not kill it earlier:
  systemd's default (90 s) is enough, Docker's (10 s) and procd's (5 s) are
  not ([Docker](#docker), [OpenWrt](#openwrt-mips-mipsel)).
- **Logs:** stderr; under systemd with journald priorities, else with UTC
  times. `hub/logs` (the web UI's log) has the last 64 KiB, but not a
  generated API token: that is printed on stderr only.
- **A serial radio lost** (adapter unplugged: a hang-up, EIO or ENXIO, or
  read errors for 5 s): the port is closed and its path opened again
  every 0.25 s to 5 s, with the line's rate and flow control; meanwhile the
  radio is silent to the backend, whose link layer recovers as after an
  NCP reset once the port is back. Lost for `exit_on_radio_loss` (60 s),
  the daemon exits with status 1: the unit's `Restart=on-failure`, a
  container's restart policy or the add-on's watchdog start it again (a
  container's device node can be stale after a replug). `hub/system`
  `radio.serial` reports the port (`connected`, `reopens`, `lost_s`,
  `write_chunk`: the bytes per write, 0 for whole frames).
- **A TCP radio** behaves as on the ESP hubs (Radios): it connects again
  at once after a connection that lasted 30 s with valid frames, else
  after 0.5, 1, 2 … 10 s, and warns of a busy bridge; TCP keepalive (5 s
  idle, 3 probes 2 s apart) drops a bridge that went silent. The daemon
  never exits for a lost TCP radio.
- **Crash reports** (API 1.7, `hub/crash`): a Rust panic leaves
  `crash.json` (the message and its thread, the build: version, commit,
  the binary's SHA-256, this run's `boot_id` and uptime, the last log
  lines, without the API token and anything token-like: a `token`,
  `password`, `secret` or `key` value, hex strings of 24 digits or more);
  the next start keeps it as the ESP hubs keep theirs (the last 3,
  `hub/crash/ack`, `hub/crash/clear`; `hub/system` `crash` {`crashed`,
  `records`, `unacked`}; `maintenance` lists `crash`), and removes the
  file once it is kept. A process killed
  by a signal or the OOM killer leaves none, and there are no core dumps
  (`hub/crash/coredump` answers `not_found`); the service manager's log
  has those.
- **HTTP clients:** a request head must arrive whole within 5 s, and one
  address holds at most 16 connections (the ingress proxy is not counted)
  of the 64 served at once, 8 of which only Home Assistant's ingress proxy
  may take (in the add-on); others get 503 (`Retry-After: 1`). A WebSocket
  session that has not authenticated within 10 s is closed (1008), and a
  message or frame over 64 KiB closes its session (1009) before it is read
  (clients send requests of a few kilobytes; the ESP hubs take 16 KiB
  frames). Requests wait for the application within 256 KiB per client
  and 4 MiB in all: the next one is read once there is room. Frames to a
  client are bounded too (16 MiB, 64 MiB for all clients; a snapshot goes
  in 64 KiB fragments as the client takes them): a client that falls
  further behind is closed (1013 `too far behind`) and subscribes again
  (`Resources::HOST`, [device-support.md](device-support.md) 14.1 "Flow
  control").
- **`hub/info` `maintenance`:** `logs`, `reboot`, `crash`, `token_rotate`
  (unless the token is configured), `updates`, the backend's features and
  `mqtt`; `firmware` only with [Self-update](#self-update) allowed (otherwise
  the package, image or add-on updates the hub: `firmware/status` says why,
  the other `firmware/*` answer `unsupported`). Not on Linux: `ncp_update`
  for a radio that is not a zigbee-rs NCP (`ncp/status` reports the radio,
  the backend and a remote radio's `link`; update the radio with the
  vendor's flasher; a zigbee-rs NCP on USB is updated over its own link,
  unless `ncp_updates = "off"`: [ncp-update.md](ncp-update.md)), `radio` (the
  radio is the configuration's), `wifi`, `mode` (no boot modes, bridge
  mode, ROM loader, GPIO resets or PTA coexistence: those are the ESP
  boards').
- **mDNS:** the hub does not announce itself, as on the ESP hubs: the
  integration is set up by address (or by the add-on's discovery). It
  only asks for a TCP radio's `….local` name (Radios), and its Matter
  bridge answers for its own Matter services ([Matter bridge](#matter-bridge)).

## Compared with the ESP hubs

The Linux hub has no flash or RAM limits, so its builds have every feature
of the application that does not depend on an ESP board:

| Feature | ESP hubs | Linux |
|---|---|---|
| Device engine, registry, automations, groups, web UI, WebSocket API (Home Assistant integration) | every image | yes |
| MQTT bridge (Zigbee2MQTT-compatible topics, Home Assistant MQTT discovery; plain TCP) | every image with `mqtt` | yes |
| Matter bridge | `zrh-pr2-matter` only (experimental) | yes, on by default ([Matter bridge](#matter-bridge)) |
| Zigbee device OTA server and image store | server everywhere, store on 8 MB+ | yes (`ota_store_mb`) |
| Network backup and restore, migration from Zigbee2MQTT/ZHA | yes | yes |
| Full catalog bank, its own download, web tools (`/zdefc/`) | 8 MB+ images | yes (the MIPS builds: no own download, [#364](https://github.com/faronov/zigbee-rs-hub/issues/364)) |
| Network map, network health, device pictures | every image (the 4 MB Thread BR images without the health's extras) | yes |
| Report a problem, ZCL/Tuya console (developer mode) | 8 MB+ images (not the GW90-TI's) | yes |
| Radios | the board's own, remote over TCP | ZRHP, EZSP, ZNP and ZiGate on a serial port or over TCP |
| Radio firmware update | ZRHP; TI and EFR32 radios on the gateways | ZRHP only ([#362](https://github.com/faronov/zigbee-rs-hub/issues/362)) |
| Green Power | with a zigbee-rs radio: every image; with EmberZNet or Z-Stack: the images for 16 MB of flash | yes, but not with a ZiGate; a Z-Stack radio needs a router with a Green Power proxy near the devices |
| API advertised by mDNS (`_zigbee-rs-hub._tcp`) | every image but `zrh-gw03` | no: the add-on's Supervisor discovery, an Avahi service file (above) ([#361](https://github.com/faronov/zigbee-rs-hub/issues/361)) |
| Crash reports | panic records and core dumps | panic records (no core dumps) |
| The hub's own firmware update (signed online update) | yes | a standalone binary, when turned on ([Self-update](#self-update)); else the package, image or add-on updates it |
| Wi-Fi, boot modes, bridge mode, GPIO resets, PTA coexistence, serial console | per board | not applicable |

## Build

```sh
cargo build -p zigbee-rs-hub                       # this machine (macOS works too)
cargo run -p zigbee-rs-hub -- --radio sim --sim-devices --data-dir target/hub-data --listen 127.0.0.1:8080
# Release binaries: static musl through cargo-zigbuild (pip install ziglang cargo-zigbuild)
cargo zigbuild -p zigbee-rs-hub --profile linux --locked --target aarch64-unknown-linux-musl
# MIPS (tier 3): nightly, the standard library built, no simulator
cargo +nightly zigbuild -p zigbee-rs-hub --profile linux --locked --no-default-features --features matter \
  --target mipsel-unknown-linux-musl -Zbuild-std=std,panic_abort
```

The web UI screenshots (`docs/images/ui/`, getting-started.md › Screenshots) come
from this build on the simulated radio: `python3 tools/screenshots.py`
(Python with `playwright` and `pillow`; `pngquant` and `oxipng` when
installed) builds the daemon, runs it on `127.0.0.1` with a fresh data
directory in `target/screenshots/`, restores a backup with fake network
values (PAN ID 0x1A2B, extended PAN ID 0011223344556677), names the
simulated devices and captures each screen; it refuses a page that shows
the host's name, user, home directory, IP addresses, the API token or
today's date. Run it again after a web UI change (`--only map,health`
for some screens; `--cargo "cargo +stable"`).
