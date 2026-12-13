**English** | [Русский](remote-radio.ru.md)

# Remote radio over TCP

The hub can run on a Zigbee coordinator radio behind a **serial-over-TCP
bridge** on the LAN instead of its board's own radio: the hub (on a Thread
BR board or a SONOFF Dongle Max) talks to the radio over a raw TCP stream,
as Zigbee2MQTT does with `serial.port: tcp://host:6638` and ZHA with
`socket://host:6638`. The Linux daemon runs on the same link
(`--radio tcp://…`, ZRHP, EZSP and Z-Stack; set in its configuration, not
with `hub/radio/set`: `docs/linux.md`).

The case it was made for: old ESP32 Zigbee gateways such as the HMG-01
Plus (CC2652P) or the eWeLink ZB-GW03 (EFR32MG21), whose ESP32 keeps
running its bridge firmware while the hub runs on a supported board and
uses their radio. Many of them can now run the hub themselves instead
(the lite edition, [lite-edition.md](lite-edition.md)); a remote radio
remains the way to keep a gateway's own firmware.

## What works

| Radio firmware | Backend | Over TCP |
|---|---|---|
| zigbee-rs NCP (ZRHP) | `zrhp` | the Thread BR and Dongle Max images (feature `remote-radio`, below); not the SLZB-06's |
| EmberZNet NCP (EZSP, ASH) | `ezsp` | the Dongle Max image (`zrh-donglem`); not the Thread BR images (below) |
| Z-Stack ZNP (CC2652P/P7, CC1352P: SLZB-06/-06P7, UZG-01, HMG-01 Plus, XZG with Z-Stack firmware) | `znp` | **experimental**: the Linux daemon and `hubctl`; no ESP image runs a Z-Stack radio over TCP (the lite edition's ZNP images drive their own board's radio only; the ZNP backend, `docs/znp-backend.md`) |

The bridges: anything that passes the radio's UART bytes through one TCP
port unchanged.

| Bridge | Typical setting |
|---|---|
| ESPHome `stream_server` | `stream_server: {uart_id: …, port: 6638}` |
| XZG / ZigStar firmware | Zigbee → serial over TCP, port 6638 |
| Tasmota TCP bridge | `TCPBaudRate 115200`, `TCPStart 6638` |
| `socat` on a computer | `socat TCP-LISTEN:6638,reuseaddr,fork FILE:/dev/ttyUSB0,raw,echo=0,b115200` |

The stream is **raw bytes**: no telnet negotiation, no RFC 2217. The
bridge's UART rate is the bridge's setting; the hub cannot change it.

## Setting it up

1. **Back up the network first** (Settings › Backup and restore, with
   keys): the backup is what carries a network from one radio to another.
2. Stop every other client of the bridge: **Zigbee2MQTT, ZHA or another
   hub must not be connected** (see "One client at a time").
3. Settings › **Zigbee radio**: *remote, over TCP*, the bridge's host name
   or IP address and port (6638 by default), the backend, optionally the
   bridge's UART rate, **Save**.
   - `auto` asks the radio right then (ZRHP, then EZSP, then Z-Stack in
     images with the ZNP backend; nothing is written to the radio, and
     nothing is reset) and keeps what answered: a remote radio always
     boots with a definite backend, nothing is probed at boot (the network
     may not be up yet). If nothing answers, nothing is stored.
   - *Bridge UART*: the radio's UART rate on the bridge (115 200 for most
     sticks and gateways), if known. The ZRHP link paces its frames and
     floors its retransmission timeout by it; without it the link runs
     without a line rate, as over USB.
4. **Restart now**. The setting applies at the next boot only.

The API: `hub/radio` (what runs, what is set, the backends of this image)
and `hub/radio/set` {`radio`, `backend`, `baud`} (`docs/device-support.md`
14.6). Back to the board's radio: *this board's own*, Save, restart.

## The board's own radio meanwhile

- **Thread BR (S3 + H2):** the H2 is held in reset (EN low) and its UART
  is not installed: no radio, nothing driven. Bridge mode and `hub rom`
  are unaffected (they reboot with the H2 released). There is no reset
  of the H2 at the hub's start (the "silent H2" reset is for the H2 only).
- **Dongle Max (ESP32 + MG24):** the MG24 is held in reset and neither
  probed nor driven; its firmware update (`ncp/update/*`, Settings › Zigbee
  radio firmware) is refused until the board's radio is used again.

## Your network and the hub's records

The hub's records (devices, names, groups, automations, the network
record) stay where they are; whichever radio runs, they belong to the
network they were made for. A remote radio meets the **same ownership
checks as a radio swap**:

- a remote radio running the hub's network (restored onto it, or the same
  NCP) is the hub's: it resumes;
- a remote radio with **another network** (one Zigbee2MQTT formed, a test
  network) leaves the records alone: ZRHP reports `ownership: mismatch`
  (the records belong to another NCP), EZSP does not even start the
  radio's network (`network/info` `held`: its channel and child count;
  `registry` `foreign` or `unverified`). Nothing is written until you
  decide, in Settings › Network or the API:
  - `network/restore` with the backup of step 1 puts the hub's network
    onto the remote radio (the devices stay paired; the frame counters
    jump ahead);
  - `network/import` (Settings › Migrate) takes the remote radio's network
    and devices over from Zigbee2MQTT or ZHA (`docs/migration.md`);
  - an EmberZNet radio: `network/adopt` (`confirm` `"ADOPT"`) starts its
    network and makes the records that network's, as after a radio swap
    (`network/registry/adopt` or `clear` decide the records alone).
    A zigbee-rs radio refuses them (`registry_read_only`): the hub's store
    holds the network a zigbee-rs NCP runs (its keys and frame counters),
    so only `network/restore` or `network/reset` replaces it, and nothing
    is deleted meanwhile.
- back on the board's radio the same checks apply the other way round.

Never run one network on two radios at once: the board's radio is idle
while a remote radio runs, but a network restored onto a remote radio and
still running on another coordinator (Zigbee2MQTT's) is two coordinators
of one network.

## Status

| Where | What |
|---|---|
| Settings › Zigbee radio | what runs and its connection, what applies after a restart, a warning |
| `hub/info` `radio` | `url`, `backend`, `state` (`connecting`, `connected`, `disconnected`), `warning`; announced (`hub_updated`) when it changes |
| `network/info` `radio`, `hub/system` `radio` | the link: state and since when, peer, connections and drops, failed attempts, bytes, the last error, protocol errors |
| `network/diagnostics` | the link as `radio`, and in `errors` (Settings › Diagnostics) the link when it is down and its warning |
| console `hub` | `radio: remote radio tcp://… connected (peer, 312 s)` |

## Connection loss

A dropped connection is a silent radio, as when an NCP resets:

- requests get their outcome by their own deadlines (a timeout, a
  delivery that is unknown), never a hang;
- the link connects again by itself: at once after a stable connection
  (30 s or longer, with valid frames from the radio), else after a delay
  of 0.5 s doubling to 10 s with every failed attempt or short
  connection, and at once when the hub's network comes up;
- then the backend's session resumes: ZRHP resynchronises with the same
  NCP (nothing is replayed if it did not restart); EZSP starts a new
  session with an ASH `RST`, as after any link failure.
- Z-Stack (ZNP) has no link layer of its own: its session goes on through
  a drop. Requests sent meanwhile time out as on a UART (6 s, 40 s for
  formation and startup; the timeouts are kept as they are, as a bridge's
  buffers can delay an answer) and end `Unknown` or by their deadlines.
  After each new connection the hub checks that the radio kept the
  session: the same IEEE, the coordinator still started
  (`UTIL_GET_DEVICE_INFO`), the same network in its NV (extended PAN ID,
  PAN ID, channel, key), the hub's endpoint still registered (its
  `AF_REGISTER` answered "duplicate"). A Z-Stack that restarted while the
  bridge was away (its `SYS_RESET_IND` went nowhere, and its endpoints and
  ZDO callbacks with it), one on which Zigbee2MQTT or ZHA formed or
  restored another network meanwhile, or another radio behind the bridge,
  gets a new session (a soft reset, the network resumed, the ownership
  checks below: another network's records stay closed).
  After a request timed out, the next one waits for a `SYS_PING` first, so
  a late answer that a bridge buffered cannot be taken for it.

There is **no hardware reset over TCP**: the backends reset a remote radio
in software only (ZRHP `SYS_RESET`, ASH `RST`, Z-Stack `SYS_RESET_REQ`);
`hub ncp reset hard` and
`hubctl reset --hard` are refused. A radio that answers neither needs a
power cycle of its bridge. The NCP health watchdog
([device-support.md](device-support.md) 14.6) works the same way: it
resets a stuck remote radio in software (`reset_line` false in
`network/diagnostics` `watchdog`), and judges nothing while the
connection is down (`held`: `radio link down`), since no reset would
reach the radio and the radio is not at fault.

TCP keepalive (5 s idle, then 3 probes 2 s apart) ends a connection to a
bridge that lost its power or its Wi-Fi within about 11 s; a send that
cannot complete within 3 s ends it too. `TCP_NODELAY` is on.

## One client at a time

A bridge with two clients (Zigbee2MQTT still connected, a second hub)
sends both the radio's answers and mixes both clients' frames on its
UART: neither works. The hub counts the protocol errors its backend sees
on a connected stream (ZRHP: frames that do not decode, frames of another
session or of none, resets that are not its own; EZSP: CRC errors, frames
that do not decode, responses to commands it did not send; ZNP: MT frames
with a bad check byte or header, indications that do not decode,
responses to requests it did not send); 20 within a
minute raise the warning *"… protocol errors on the stream in
the last minute: another client connected to the bridge (Zigbee2MQTT,
ZHA, a second hub), or a bridge UART rate that does not match the
radio's"* in `hub/info`, the diagnostics, Settings and the log. Stop the
other client, or fix the bridge's UART rate.

A bridge that takes **one client only** may accept the hub's connection
and close it at once while another client holds its slot. Each such
short connection (ended within 30 s, or without a valid frame) counts in
`short_connections` and is followed by the growing retry delay, so the
hub tries at most every 10 s instead of reconnecting in a loop; 5 in a row
raise the warning *"the bridge ended … connections in a row soon after
they were made, without valid data: another client may hold its only
client slot …"*, and the log notes the first three of a streak, then every
tenth. The warning ends, and the delay starts over, as soon as a
connection proves stable (30 s with valid frames), while it is up.

## Network recommendations

- **Ethernet** on the bridge (or the hub) if it has it. Zigbee2MQTT's
  documentation discourages Wi-Fi-to-Wi-Fi links for a coordinator: every
  frame and acknowledgement crosses the air twice, and Wi-Fi stalls of a
  second or more cost retransmissions and sometimes a session.
- Give the bridge a fixed address (a DHCP reservation). A name works if
  the hub's DNS resolves it; mDNS `.local` names may not.
- Keep the hub and the bridge on the same LAN segment.

## Security

The bridges are **unauthenticated plain TCP**. Anyone who can reach the
bridge's port can talk to the radio with its own protocol: read what the
radio receives, add devices, read the network key with the radio's own
commands, or disturb the hub's session. So:

- keep the bridge on a trusted LAN (or a VLAN of its own), never exposed to
  the internet or a guest network;
- if the bridge or your router can, allow its port from the hub's address
  only;
- the hub connects to the configured host and port only, never listens for
  the radio, and sends nothing but the radio's protocol; the setting takes
  `tcp://host:port` and nothing else (no user information, path or other
  scheme).

## Limitations

- **No firmware updates of a remote radio**: update it the way its bridge
  offers (XZG/ZigStar's web page, a USB cable).
- **No hardware reset** (above) and no change of the bridge's UART rate.
- **Z-Stack (ZNP)** radios: the Linux daemon and `hubctl`; no ESP image
  runs one over TCP (`zrh-donglem --features znp` builds it with
  the remote radio: a Z-Stack radio over TCP adds 11.7 KB to that build;
  `docs/znp-backend.md`, "In the firmware").
  As on a serial port: Z-Stack 3.x.0 only, no Green Power, experimental.
- **The Thread BR images run ZRHP radios only.** The EZSP backend for
  them exists (`firmware/hub` feature `ezsp`, built by CI) but is in no
  image: it adds about 190 KB, and the 8 MB image with it measured
  3,196,064 B, 50 KiB more than its 3 MiB slot (the 4 MB image has less
  room still). Use the Dongle Max or the Linux daemon for a remote
  EmberZNet radio.
- One remote radio per hub, one hub per bridge.
- **Cost** (CI app images, with and without the build feature
  `remote-radio`): about 42 KB of the Thread BR images (112 KiB still
  free in the 8 MB image's 3 MiB slot, with the crash reports) and 45 KB
  of the Dongle Max image, whether a remote radio is used or not; the
  SLZB-06 image is built without it.

## Tested on hardware

Lab Thread BR board (S3 N4R8, the 4 MB image of this change) on Wi-Fi,
and a BRD4187A (EFR32MG24) with the zigbee-rs ZRHP NCP 0.1.3 at 115 200 Bd
behind a serial-over-TCP bridge on a computer of the same LAN (a small
Python bridge with `stream_server`'s semantics: every client gets the
UART's bytes, every client's bytes go to the UART):

- `auto` asked the radio in 0.3 s ("zigbee-rs ZRHP NCP 0.1.3 … at
  115200 Bd") while the hub ran on its H2.
- On the remote radio: the H2 held in reset, the bridge connected 3 s
  after the Wi-Fi; the hub's records (the H2's network) met another NCP:
  `ownership` `mismatch`, `registry` `unverified`, rules refused, no device
  traffic, nothing imported, and the whole 1 MiB `hubdata` partition read
  back byte-identical after the session.
- A second ZRHP host on the bridge: the warning within about 10 s.
- The radio's own network restored onto it through the hub: `owned`,
  the network map over the air (a router, LQI 135/138); after
  `hub/reboot` the network was `owned` and up again 11 s later.
- The bridge stopped for 15 s and for 3 min: `hub/info` `radio`
  `disconnected`, the diagnostics name it, requests end by their
  deadlines; connected again 7–9 s after the bridge came back, the session
  resumed at once, the network map worked.
- Back on the H2 (and the test's records replaced by the ones of before):
  the same network and devices.

Z-Stack (ZNP): the Linux daemon built for macOS on a SONOFF ZBDongle-P
(CC2652P, Koenkk's Z-Stack 3.x.0 20250321) behind the same kind of
bridge: `auto` and `--probe` found it, the session ran the stick's
network, a bridge stopped and started again left the session as it was,
and a stick reset while the bridge was away got a new session at the
reconnect (`docs/znp-backend.md`, "On a CC2652P stick").

Not run on hardware: EZSP over TCP (host tests only), the Dongle Max on a
remote radio, ESPHome, XZG and Tasmota bridges themselves, a Wi-Fi bridge.

## For developers

- `crates/hub-link`: the link (`TcpLink`, `TcpPort`, `Radio`), the ZRHP,
  EZSP and ZNP port traits behind features, a loopback bridge to the
  simulated NCPs (feature `bridge`) and the tests: connect, drop and
  reconnect, an outage longer than the link timeouts, garbage on the
  stream, the NCP health watchdog held during an outage, over the three
  simulators; for Z-Stack also the tables read through the twin ZDO
  answers, an NCP reset seen over TCP and one missed while the bridge was
  away, and the watchdog's `SYS_RESET_REQ`. With the backend features
  `TcpLink` is a `hub_coord::watchdog::RemoteLink` (`HubConfig::remote`,
  `EzspOptions::remote`, `ZnpOptions::remote`; `connections()` for ZNP's
  check after a reconnect).
- The feature `remote-radio` (`hub-app`, `firmware/hub`, `firmware/gateway`)
  brings all of it in: on by default in `hub-app` and `tbr-hub` (every
  Thread BR image; implied, not marked in the image), enabled by
  `firmware/donglem`, off in `firmware/slzb06` (its own radio is the
  point of that board, and the image has no PSRAM). Without it
  `hub/radio` and `hub/radio/set` answer `unsupported`, the maintenance
  feature `radio` is absent (also where the platform keeps a radio
  setting) and the web UI hides the card; a smaller edition builds with
  `--no-default-features --features zrhp,app,…` (CI builds one).
- `hub_app::radio`: the setting (`RadioConfig`), the probe of `auto`, the
  status JSON; `Backend::remote(link)` reports it.
- `hubctl --tcp HOST[:PORT] [--baud N] serve` runs the whole hub on a
  remote radio from a desktop (`--backend ezsp` for EmberZNet, `--backend
  znp` for Z-Stack); `hubctl --tcp HOST[:PORT] probe` prints what the
  radio runs (JSON).
