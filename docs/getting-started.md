**English** | [Русский](getting-started.ru.md)

# Getting started

The [README](../README.md) in more detail: what to know before you flash,
which board to take, the first steps, updates and devices.

## Safety notes

- **Back up the stock firmware first.** It is your only way back to the
  manufacturer's firmware. Each board's guide shows how.
- **Most boards are experimental.** Check the status in the
  [table](../README.md#supported-hardware). On an untested board you may be the
  first to run the hub. If you are new to flashing, start with a 🟢 or 🟡
  board.
- **Flashing can brick a gateway.** A wrong image, a wrong port or a power
  loss while flashing can leave it unable to start. Usually USB and your
  backup bring it back. Gateways without USB need a USB-UART adapter for
  that.
- **Back up your Zigbee network** before big changes: **Settings ›
  Backup and restore › Download backup** in the web interface.
- Recovery and the ways back, for every board:
  [Compatibility and recovery](compatibility.md).

## The boards and their status

The table is in the [README](../README.md#supported-hardware).

What the status means:

- 🟢 **Tested**: the board passed our hardware checklist.
- 🟡 **Reported**: at least one unit has run the hub. There is no full test.
- ⚪ **Untested**: the firmware is built, but we have no report of it
  running yet. You may be the first.
- 🧪 **Experimental**: work in progress.

"Tested" on the Thread Border Router board means the 4 MB version. The
Dongle Max was tested with the zigbee-rs radio firmware and with SONOFF's
EmberZNet. Details for every board: [Supported hardware](hardware.md) and
[Compatibility and recovery](compatibility.md).

The two SONOFF Zigbee Bridge Pro models are different hardware. Check the
model name, usually on the label. ZBBridge-PR2 is Gen2: it has a USB-C port and the hub
installs over USB. ZBBridge-P is the first generation: its micro-USB port
is for power only, so you need a USB-UART adapter.

On Linux the hub works with common USB sticks: EmberZNet sticks such as
the SONOFF ZBDongle-E and Home Assistant Connect ZBT-1, and TI Z-Stack
sticks such as the SONOFF ZBDongle-P (experimental). A gateway without
enough memory for the hub can still serve as a
[remote radio](remote-radio.md).

## First steps

1. **Back up the stock firmware.** Your board's guide shows how.
2. **Flash the hub.** Open the web flasher
   <https://faronov.github.io/zigbee-rs/flasher/> in Chrome or Edge on a
   computer. Connect the gateway by USB, pick your board and press
   **Install**. Some boards need other steps: follow your board's guide.
   Gateways without a USB data port need a USB-UART adapter, a small
   USB-to-serial board.
3. **Connect it to your network.** Gateways with Ethernet: plug in the
   cable. For some boards, the web flasher shows **Connect to Wi-Fi** right
   after the install. Otherwise, the hub opens its own Wi-Fi
   network, `zrh-<board>-XXXX` (the Thread Border Router board only after
   **Set up Wi-Fi** in the flasher's
   [console](https://faronov.github.io/zigbee-rs/flasher/console/)). Join it
   from your phone and choose your Wi-Fi on the page that opens. Then hold the hub's button for 3–10
   seconds to confirm. ([Details](setup.md))
4. **Open the web interface** at `http://zrh-<board>-xxxx.local/` or at the
   hub's IP address. It asks for the API token, the hub's password for
   apps. Click **Get the token with the hub's button** and hold the hub's
   button for 3–10 seconds.
5. **Connect Home Assistant.** You do not need MQTT. Install the
   integration with [HACS](https://hacs.xyz/): add
   `https://github.com/faronov/ha-zigbee-rs-hub` as a custom repository of
   type *Integration* and download *zigbee-rs hub*. Restart Home Assistant.
   Then go to **Settings › Devices & services**. If your hub was found, press
   **Add** and hold its button for 3–10 seconds. If not, choose **Add
   integration › zigbee-rs hub** and enter the hub's address, port `80` and
   the API token.
   ([Details](home-assistant.md))
6. **Pair your devices.** Click **Permit join** in the web interface, or
   briefly press the hub's button. This lets new devices join for a few
   minutes. Then put the device into pairing mode.

Coming from Zigbee2MQTT or ZHA? You can move your network to the hub
without pairing your devices again: see
[Migrating from Zigbee2MQTT or ZHA](migration.md).

## Updates

Every gateway in the table updates online, except the ESP32-S31. Open **Settings › Firmware** in the web interface, or
install the update that Home Assistant shows. The hub's updater checks
the release's signature before it installs it. The new version must start
and work for a minute; otherwise the updater puts the last good version
back (the SONOFF Dongle Max has no automatic way back). Your network,
devices and settings are kept. The ESP32-S31 is built and flashed from
source. On Linux, update the program or the container; the program can also
update itself (`self_update = true`). **Settings** also updates the hub's Zigbee radio, and
the hub can update your Zigbee devices over the air (Zigbee OTA). Details:
[Updating](updating.md).

## Device support

Devices that use the standard Zigbee functions, called clusters, work
without any extra files, like in ZHA. These include lights, plugs,
switches, sensors, thermostats and covers. For everything else the hub
uses a signed catalog of device definitions built from
[zigbee-herdsman-converters](https://github.com/Koenkk/zigbee-herdsman-converters),
the device library of Zigbee2MQTT. The catalog updates without reflashing
the hub. Some definitions there need vendor-specific code that the hub
does not have yet: part of the Philips Hue, Tuya and Aqara (Xiaomi) range.
Such a device still joins, and you get what it reports through the
standard clusters, such as a temperature reading. Vendor-specific extras
may be missing. The device's page in the web interface shows which
definition it uses. Details: [Device support](device-support.md).

## Report a problem

The issue forms ask for what helps, and say what to leave out:

- [Bug report](https://github.com/faronov/zigbee-rs-hub/issues/new?template=bug-report.yml):
  something in the hub does not work as it should. In the web UI,
  **Settings › Diagnostics › Report a problem** fills it in for you.
- [Device support](https://github.com/faronov/zigbee-rs-hub/issues/new?template=device-support.yml):
  a device the hub does not support, or not fully. The device's page has
  a **Report device support** button that fills it in.
- [Hardware report](https://github.com/faronov/zigbee-rs-hub/issues/new?template=hardware-report.yml):
  you ran the hub on a board, whether it works or not. It asks for the
  board, the hub and radio firmware versions, how you installed it and
  what works. Your reports move boards from ⚪ to 🟡.

The web UI's buttons (not in the 4 MB images and the AVATTO GW90-TI's) replace IP and MAC
addresses, IEEE and NWK addresses, PAN IDs, the channel, keys, tokens,
Wi-Fi and host names with placeholders and show you the text before
anything is sent. Remove them from logs and other files you attach
yourself.

## Screenshots

The web interface, shown with demo data.

| | |
|---|---|
| [![Devices](images/ui/devices.png)](images/ui/devices.png) **Devices**: your devices and their sensors | [![A device](images/ui/device.png)](images/ui/device.png) **A device**: controls, settings and diagnostics |
| [![Network map](images/ui/map.png)](images/ui/map.png) **Map**: which devices hear each other ([more](network-map.md)) | [![Network health](images/ui/health.png)](images/ui/health.png) **Health**: weak links and radio problems ([more](network-health.md)) |
| [![Firmware update](images/ui/firmware.png)](images/ui/firmware.png) **Settings › Firmware**: online updates ([more](updating.md)) | [![Setup page](images/ui/setup.png)](images/ui/setup.png) **Setup page**: Wi-Fi setup from your phone ([more](setup.md)) |
