**English** | [Русский](updating.ru.md)

# Updating the hub, its radio and your devices

## Updating the hub and its radio

Settings › **Firmware** and **Zigbee radio firmware** in the web UI,
or any API client (device-support 14.12): Home Assistant's update
entities, `hubctl`, a script. *Check for update* reads the releases in the
browser (the GitHub Pages mirror, and GitHub's newest hub release, which the
mirror gets later); the hub itself downloads nothing.

- **The hub (S3): its updater** ([docs/safeboot.md](safeboot.md)).
  The safeboot layout keeps a small updater in `factory` next to the
  hub's one app slot. *Update* with a file, or *Install* a release:
  the hub reboots into the updater (`firmware/safeboot`), which takes the
  file on the same address or downloads the signed release itself,
  checks it, writes it and boots it on trial; the page follows it and
  comes back. The new image confirms itself after a minute with its API
  reachable; one that never does brings the updater back, which reinstalls
  the last good release. The network, devices and settings stay. With
  curl: `firmware/safeboot {"for": "upload"}`, then
  `curl --data-binary @app.bin -H "Authorization: Bearer $TOKEN" http://<hub>/upload`.
  Over USB: the web flasher, or `tools/safeboot-upload.py` on the
  updater's USB console. The first install of 0.5.0 is an erase install
  (new partition table).
- **The lite edition (HMG-01 Plus, Zigbee Bridge Pro, AVATTO GW90-TI, eWeLink ZB-GW03; its updater has run on a Bridge Pro's unit)** updates the
  same way through the same updater built for its classic ESP32 (one build per board)
  (`docs/lite-edition.md`, "Updates"): Ethernet or Wi-Fi in the updater,
  the trial confirmed once an interface has an address and the app
  answers.
- **The H2 NCP (`ncp/update/*`, both layouts)**: the zigbee-rs NCP
  release's app file for this board (`zrhp-ncp-h2-br-<ver>-app.bin`;
  optionally its bootloader, partition table and otadata) is staged in
  RAM and checked (an ESP32-H2 image; a zigbee-rs NCP must be the Thread
  BR board's build, not the H2 DevKit's USB one; anything else needs
  `foreign`). `ncp/update/start` backs the network up with its keys,
  parks the hub's link, resets the H2 into its ROM serial loader
  (EN/BOOT, GPIO7/8) and writes it over UART1 at 460 800 Bd: the
  bootloader and partition table only when they differ from the H2's (by
  MD5), the app at 0x10000 and a blank otadata, each verified by MD5,
  three attempts. The network, keys and identity in the H2's `zbnv` stay.
  Then the H2 boots the new firmware, the hub waits for its ZRHP session
  (version checked) and restarts. A failure before anything was written
  leaves the old firmware running; one after it leaves the H2 in its ROM
  loader: start again (the file is still in RAM) or `ncp/update/reset`.
  The hub's boot also resets an H2 that does not answer (a flash cut by a
  power loss), and the file is uploaded and flashed again. About half a
  minute for a 740 KiB app.
- **EmberZNet radios through their Gecko bootloader** (the Dongle Max's
  MG24, [docs/dongle-max.md](dongle-max.md); the ZB-GW03's
  EFR32MG21, [docs/zb-gw03.md](zb-gw03.md)): an uploaded GBL, or
  **online** an image from a pinned allow-list compiled into the hub
  (`hub_core::gecko::pinned`: SONOFF's EmberZNet 7.4.5 for the Dongle Max;
  CoolKit's 7.4.5.0 for a ZB-GW03 V1.4, Tasmota's 6.7.8 as a V1.2's repair
  image): the browser downloads it, the hub takes it only with the pinned
  size and SHA-256. The network is backed up and kept first.
- **TI radios through their ROM bootloader** (the lite edition's CC2652P/P7,
  [docs/lite-edition.md](lite-edition.md)): Koenkk's `.hex` or a
  whole-flash `.bin`, refused when its CCFG names another bootloader pin.

The *Zigbee radio firmware* card is there from the hub's start, also while
the radio gives the hub no session (a firmware the backend refuses, a
radio left in its bootloader): it is the way out then.

## Device firmware updates (Zigbee OTA)

[docs/ota.md](ota.md), API in device-support 14.11: the hub is the
OTA Upgrade server (cluster 0x0019)
of its network and downloads nothing itself. Two image sources:
**streaming**: a connected client — Home Assistant (preferred), a browser
tab (**Updates** on a build without the store, "keep this tab open"),
`hubctl ota-stream` — offers a file it holds and answers
`ota/block_needed` with `ota/block_data`; the hub keeps a 4 KiB window per
stream (at most 4 streams with PSRAM, `Resources::ota_streams`), answers
the device WAIT_FOR_DATA while a chunk is on its way and ends the transfer
cleanly when the client goes away (the device retries later). **Image
store** (feature `ota-store`: the 8 MB S3, the 16 MB GW90-TI and
ZBBridge-PR2, the Dongle Max, Linux): uploads (web UI, Home Assistant,
`hubctl ota-upload`; resumable, `replace` at begin, checked in flash:
header, sub-elements, SHA-256) go to a flash region of their own (1 MiB
of `hubdata` on the 8 MB S3, 6 272 KiB on the 16 MB tables, 1 MiB of
`files` on the Dongle Max), kept through hub updates and re-checked at
boot. **Zigbee OTA is in every image**
(feature `ota`, implied by `ota-store`): the 4 MB images (after 0.5.0)
serve streamed images only; up to 0.5.0 they had no server (`ota/*`
answered `unsupported`; an endpoint stored by an older image is
registered again at start). The
Koenkk/zigbee-OTA index is fetched by Home Assistant (the web page has no
index search; the page budget is 36 KiB gzip, the Updates module's 3 KiB). Per device: policy
`manual` (default), `auto` (schedule window) or `off` (never: `ota/start`
refused, a running job aborted; decided); Image
Notify (sleepy devices through the queue); blocks of min(device, 48 B,
NCP `max_asdu` − 17); page requests answered one block at a time (at most
128, decided; sharing the pacing slots with the other devices); pacing; at most 2
downloads at once; abort (an aborted or unapproved Upgrade End gets
ABORT, never "install now"); progress events; resumable after a hub
restart. Home Assistant: one `update` entity per device (upload to the
store or streaming). Host tests: simulated OTA client behind the
simulated NCP, Home Assistant end to end with `hubctl --sim --sim-ota`.
Hardware (octal 4 MB lab board, lab build with `ota` of this branch
at 6efb7ab): the zigbee-rs C6 updated twice by streaming, with the client
away and a hub restart mid-download, no panic, internal heap flat
(results in [docs/ota.md](ota.md#hardware-results)); not yet on
hardware: the 8 MB store. App image vs main (3c777d2, quad PSRAM, CI):
8 MB (`mqtt,advanced,ota-store`) 2 933 504 B, +131 232 B, 93.3 % of the
3 MiB slot; 4 MB (`mqtt`, no Zigbee OTA) 2 785 520 B, +3 632 B (generic
plumbing kept in every image: app clusters and their outcomes, events
serialized once), 92.4 % of the 2 944 KiB slot; no static RAM.
zigbee-rs devices advertise OTA manufacturer code 0x6D6B
(devices on older firmware: one transition file with 0x1234).
