**English** | [Русский](setup.ru.md)

# Installing and first setup

This page explains how the hub gets onto your gateway and onto your
network. Your board's own page has the exact steps for it: see
[Supported hardware](hardware.md). On Linux, see [linux.md](linux.md).

## The web flasher

Hub firmware comes from the tagged GitHub releases of this repository
(`hub-v*`). Radio firmware for zigbee-rs radios comes from the releases of
[zigbee-rs](https://github.com/faronov/zigbee-rs) (`ncp-v*`).

Most boards install from the browser:
**<https://faronov.github.io/zigbee-rs/flasher/>**

- Use Chrome or Edge on a desktop computer. The page uses Web Serial and
  [ESP Web Tools](https://esphome.github.io/esp-web-tools/).
- Connect the gateway with a USB cable, pick your board and press
  **Install**.
- The zigbee-rs book has the details, in its chapter "Web Flasher".

The Thread Border Router board has its own steps:
[thread-br-board.md](thread-br-board.md#installing-with-the-web-flasher).

## Wi-Fi right after a USB install (Improv Serial)

The gateway images (the lite edition and the Dongle Max) answer Improv
Serial on their console port. Right after a USB install, the web flasher
offers **Connect to Wi-Fi**. It stores your Wi-Fi name and password over
the same cable. There is no list of networks: type the network name
(`hub_core::improv`).

## Setup without a network

A hub without a network opens its own Wi-Fi network for setup.

### When it opens

- The hub has had no network address for 30 s since it booted: no
  Ethernet address and no Wi-Fi credentials.
- If Wi-Fi credentials are stored but the connection keeps failing, it
  waits 2 minutes instead.

The network is called `zrh-<board>-XXXX`, for example
`zrh-hmg01-plus-XXXX` or `zrh-thread-br-XXXX`. `XXXX` comes from the hub's
MAC address.

Without PSRAM (the lite edition) the setup network opens only while
Ethernet has no address. It then uses the Wi-Fi fallback's driver and its
memory check. The SLZB-06's Ethernet-only image has no setup network.

### Connecting

1. Join `zrh-<board>-XXXX` from your phone.
2. The phone offers to **sign in to the network** and opens the setup page
   by itself. This is a captive portal: while the setup network runs, every
   DNS name points to the hub. The phones' connectivity checks get the page
   (Android's `generate_204`, Apple's `hotspot-detect.html`, Windows'
   `connecttest.txt`, Firefox's).
3. If the page does not open, open `http://192.168.71.1/` by hand. The
   console command `setup` and the log print this address.

The page lists the Wi-Fi networks in range. It scans at most once every
30 s, and never while the hub is connecting. Enter your Wi-Fi name and
password. Boards with Ethernet also offer **Ethernet only**: no Wi-Fi
station and no setup network again. The console command `setup on` undoes
it.

### Confirming on the hub

The setup network is **open**. Anyone in range can join it and read what
crosses it, including the Wi-Fi password you type. This is true of any open
setup network. Set the hub up close to it, and quickly.

So the page alone changes nothing. Your change (Wi-Fi credentials or
Ethernet only) waits up to 2 minutes for a **confirmation on the hub**:

- **Hold the hub's button for 3–10 s.** On the ESP32-S3 boards this is the
  BOOT button. A short press still means "permit join", whatever the page
  does.
- Or type `setup confirm` on the USB console. `setup` shows the change that
  is waiting.

The page tells you which button to use and how much time is left. The LED
blinks fast once you have held the button long enough: release it then. It
lights for a second when the hub takes the change.

Rules that keep a stranger on the setup network from taking over:

- The confirmation applies exactly the change that was waiting. No request
  follows it, so there is nothing left for someone else to race.
- A hold counts only for a change that was already waiting when the hold
  began. A change requested during the hold is voided.
- Any other request in the meantime voids the waiting change for the rest
  of the 2 minutes. That includes another device, another change, or the
  same page's session replayed from another device (checked by address and
  by the DHCP lease's MAC). The page says so.
- The page also warns you when another device's change is waiting.

### After the hub is on your network

- The page shows the hub's address, `http://<address>/`, with a copy
  button. It also shows the hub's **`.local` name**,
  `http://zrh-<board>-xxxx.local/`. Every image with Wi-Fi or Ethernet
  announces this name over multicast DNS. Routers also list the same name
  from DHCP.
- The page keeps showing both after the setup network is gone. The console
  prints them too.
- The setup network closes two minutes after the hub gets the address of
  the Wi-Fi change from the page. If another interface got an address, it
  closes after one minute.

The **API token never crosses the setup network**. The web UI and the
WebSocket API refuse requests that come through it, because a browser
would send its stored token over it. Get the token with the button
(below) or with the USB console's `token` command.

Code: `hub_core::setup` (when the network opens, the button press),
`zrh_espapp::setup` (the page's requests), and each firmware's `net`
module.

## The API token without the console (link button)

The web UI and Home Assistant need the hub's API token. When the web UI
asks for it on your home network, it offers **Get the token with the hub's
button**:

1. Click the button on the page. The page asks the hub (`hub/link/start`,
   sent before `auth`; API 1.12).
2. Within a minute, hold the hub's button for 3–10 s. On the ESP32-S3
   boards this is the BOOT button. `link confirm` on the USB console does
   the same.
3. The hub answers the page with the token.

This works like the link button of a Hue bridge: you prove that you are
standing at the hub. Its rules:

- One request waits at a time, and one hold answers it.
- A second client asking meanwhile voids both requests for a minute. A
  stranger on your network can only cancel, never take the token that the
  owner holds the button for.
- A request made during the hold is voided.
- If a setup page's change is waiting too, the hold answers neither.
- It never works over the setup network: its clients cannot reach the API.
- Only a client on the hub's own subnet may ask, whatever it sends.
- A WebSocket is not subject to CORS. So a browser may ask only from the
  hub's own page: its `Origin` must be the hub's address or
  `zrh-<board>-xxxx.local`. Another site's page, or a name rebound to the
  hub's address, is refused.

From another subnet or VLAN the button does not work. Read the token on the
USB console (`token`), or make a new one in the web UI (Settings › Hub ›
**New API token**); all other clients then need the new one.

## Next steps

- Connect Home Assistant: [home-assistant.md](home-assistant.md).
- Create the Zigbee network: a fresh hub has none. Click **Create
  network** on the Network card (Devices page) or use Settings › New
  network; until then *Permit join* answers "there is no Zigbee network
  yet". If the card says the radio's firmware does not fit it ("…its Zigbee stack does not start"), the
  radio needs other firmware: the message says which (for the Thread BR
  board: [its troubleshooting](thread-br-board.md#troubleshooting)).
- Pair your devices: click **Permit join** in the web UI, or press the
  hub's button briefly. Then put the device into pairing mode.
- Moving from Zigbee2MQTT or ZHA? You can keep your devices without
  pairing them again: [migration.md](migration.md).
