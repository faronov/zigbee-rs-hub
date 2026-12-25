**English** | [Русский](install-codes.ru.md)

# Install codes

Some devices join a network only with the link key derived from their
**install code**: a code printed on the device, its box or its manual, often
as a QR code. Bosch, Schneider/Wiser, Danfoss, Legrand, Ubisys and others
ship such devices; Zigbee 3.0 certification asks every device to support
it. The hub gives the trust center (the coordinator) that key for the
device's IEEE address, then joining is opened as usual. Without it, the
trust center sends the network key encrypted with the well-known key
`ZigBeeAlliance09`, which such a device cannot read: it never joins.

- Web UI: Network › **Install code…** next to *Permit join*.
- API: `network/install_code/add`, `/remove`, `/list` and
  `network/permit_join` `install_code_only` (API 1.10; on the zigbee-rs
  NCP API 1.11,
  [device-support 14.6](device-support.md#146-network-and-hub-maintenance-api-12)).
- MQTT: Zigbee2MQTT's `bridge/request/install_code/add`
  ([14.10](device-support.md#1410-mqtt-bridge-zigbee2mqtt-compatible-api-13)).
- Home Assistant: the service `zigbee_rs_hub.add_install_code`
  ([ha-zigbee-rs-hub](https://github.com/faronov/ha-zigbee-rs-hub)).

## The code

An install code is 6, 8, 12 or 16 bytes followed by its 2-byte CRC
(CRC-16/X-25: reflected polynomial 0x1021, initial value and final XOR
0xFFFF, written low byte first): 8, 10, 14 or 18 bytes, 16 to 36 hex
digits. The hub checks the length and the CRC, so a mistyped digit is
refused ("the CRC does not match"), and derives the link key with the
Matyas-Meyer-Oseas hash over AES-128 of the code and its CRC (Zigbee R22
§B.6 and §C.5, BDB §10.1): for example the code
`83FED3407A939723A5C639B26916D505C3B5` gives the key
`66B6900981E1EE3CA4206B6B861C02BB` (Silicon Labs AN1089). The tests use the
specification's and Silicon Labs' vectors (`hub_coord::install_code`).

Accepted text (`code` in the API), spaces, `-`, `:` and `0x` ignored in
hex:

| Form | Example | Seen on |
|---|---|---|
| the code alone (then the IEEE address separately) | `83FE D340 7A93 9723 A5C6 39B2 6916 D505 C3B5` | labels |
| `<ieee>,<code>`, `<ieee>;<code>`, `<ieee> <code>`, `<ieee>\|<code>`, `\|<ieee>\|<code>\|` | `0017880108A1B2C3,83FE…C3B5` | Zigbee2MQTT's `install_code`, Müller-Licht, Innr, Consciot, frient |
| CSA (Zigbee Alliance) QR payload: `Z:<ieee>$I:<code>` among other `$`/`%` fields | `Z:0017880108A1B2C3$I:83FE…C3B5%G$M:4100…` | Ubisys, Danfoss, Inovelli, Ledvance, Enbrighten, IKEA |
| Aqara | `G$M:751$S:…$D:…$A:<ieee>$I:<code>` | Aqara |
| Philips Hue | `HUE:Z:<code> M:<ieee> D:… A:…` | Hue |
| Bosch (95 characters; 91 with the link key itself instead of the code) | `RB01SG<34 digits><ieee>DLK<code>` | Bosch |

A code without its CRC is refused (the CRC catches a mistyped digit); a
16-byte value without a CRC may be a link key derived already: give it as
`key`.

The IEEE address is written most significant byte first, as the device's
label and Zigbee2MQTT show it (`00:17:88:01:08:A1:B2:C3`, `0x00178801…`,
or the hub's `zb:00178801…`). A text with an address and a separate `ieee`
must agree. A link key derived already can be given as `key` (32 hex
digits) instead of a code.

## How it works

The hub keeps the code (the derived key only) for its device until the
device has joined, the code is removed, or it expires: 1 hour by default
(`ttl_s` 60 s to 24 h). The device has joined when it announces itself
(its Device_annce): the trust center's admission alone does not use the
code up, as the key transport or the link key exchange may still fail and
the device try again with the same key (`list` shows such a code as
`admitted`; it is still imported into every window, also one open to
install codes only). At most 8 codes wait at once. Codes and keys are
never logged nor returned (`list` shows the device and the time left; the
MQTT answer names the device). A network reset, a new formation or a
restore drops them. A hub restart forgets them (they are kept in RAM).

A backup says which devices hold a key the hub cannot tell from an install
code's (`provisioned_link_keys` in `metadata.internal.zigbee_rs`). After a
restore onto a zigbee-rs NCP a factory-reset device joins again with the
well-known key only when its key was negotiated with the trust center. Any
other is offered its old key first. That is right for a device that has only
its install code's key; one without an install code fails this attempt. Wait
half a minute and pair it again, or remove it from the hub first. Backups of
hub 0.7.7 and earlier, Zigbee2MQTT and ZHA do not say it; there every key
counts as an install code's.

Joining is opened as always (`network/permit_join`). By default every
device may join: the one with an install code with its key, the others
with the well-known key. With `install_code_only` the trust center admits
only devices that have a code waiting, for that window (refused when none
waits); the policy ends with the window.

Every backend takes them: EmberZNet (EZSP), Z-Stack (ZNP) and the
zigbee-rs NCP (ZRHP) from the image with capability bit 27
(`INSTALL_KEYS`, [below](#zrhp-zigbee-rs-ncp)). `hub/info` `maintenance`
lists `install_codes` and `install_code_only` where the NCP has them;
elsewhere the requests answer `unsupported`.

| | EZSP (EmberZNet 6.7–8.x, EZSP 8–18) | ZNP (Z-Stack 3.x.0) | ZRHP (zigbee-rs NCP) |
|---|---|---|---|
| Key to the trust center | `importTransientKey(eui64, key)` (frame 0x0111; EZSP 8–12: `addTransientLinkKey`, 0x00AF; the SDK's transient key table) while joining is open: imported when a window opens, before the well-known key's wildcard entry (so that the device's own entry is found), and at once when a code is added during a window; the NCP drops transient keys 300 s after their import (`TRANSIENT_KEY_TIMEOUT_S`) and when joining closes (`clearTransientLinkKeys`) | `APP_CNF_BDB_ADD_INSTALLCODE` (0x2F 0x04) with format 2, the derived key, at once (Z-Stack keeps it in its TCLK table, NV): format 1, the code with its CRC, takes 16-byte codes only | `SEC_SET_INSTALL_KEY` (0x040B) {IEEE, the derived key, `ttl_s` the code's time} at once; the NCP keeps it in RAM (its install-key table), so the hub replays every waiting code with its remaining time after each NCP restart |
| Install codes only | trust center policy `ALLOW_JOINS \| ALLOW_UNSECURED_REJOINS \| JOINS_USE_INSTALL_CODE_KEY` (0x13) and no wildcard key | `APP_CNF_BDB_SET_JOINUSESINSTALLCODEKEY` (0x2F 0x06) on, off when the window closes or ends (also cleared by an NCP reset) | `NWK_PERMIT_JOIN` flags bit 1 for the window (others refused: `EVT_DEVICE_JOINED` decision 1); it ends with the window or a `NWK_PERMIT_JOIN` without it; replayed with the window's remainder after an NCP restart |
| Removal, expiry | the transient key table rebuilt without it while joining is open | `ZDO_REMOVE_LINK_KEY` (clears the TCLK entry and its install code entry) | removal: `SEC_SET_INSTALL_KEY` with `ttl_s` 0; expiry: the NCP drops it by its own `ttl_s` (nothing sent). Neither touches a device that joined |
| The device admitted (`trustCenterJoinHandler`, `ZDO_TC_DEV_IND`, `EVT_DEVICE_JOINED` decision 0) | the code stays `admitted`, its transient key in every window | the code stays `admitted`; its entry is never erased from then on (it may be the device's link key), also when the code is removed or expires | the code stays `admitted`; the NCP keeps the entry until the device verified its unique link key, or the code expires or is removed |
| Its Device_annce | the code is used up; its transient key goes when joining closes | the code is used up; the entry is the device's link key now and stays | the code is used up; `ttl_s` 0 (the NCP needs it no more) |
| `hub/info` `maintenance` | `install_codes`, `install_code_only` | `install_codes`, `install_code_only` | `install_codes`, `install_code_only` with capability bit 27 (API 1.11) |

Notes:

- EZSP: the transient key table holds the codes of an open window and the
  well-known key; an NCP image with a small table refuses a code
  (`TABLE_FULL`, logged; the code stays waiting). Install codes need no
  configuration of the NCP.
- ZNP: adding a code for a device that is on the network already replaces
  its link key in Z-Stack (it joins again with the code). Remove the
  device first, or pair it again.
- A code that expires on ZNP while the hub is off stays in Z-Stack: the
  device can still join with it later.
- ZRHP: a hub restart forgets the codes, as on every backend; a zigbee-rs
  NCP that did not restart with it keeps its copies until they expire.
- ZRHP: install codes need a zigbee-rs NCP image with capability bit 27
  (`INSTALL_KEYS`). An older image has neither `install_codes` nor
  `install_code_only` in `hub/info`, and the requests answer
  `unsupported`: the hub never sends it `NWK_PERMIT_JOIN` flags bit 1,
  which it would ignore (joining would open to every device). When the
  NCP restarts as such an image, the hub drops the codes waiting and does
  not reopen a window that was open to install codes only.
- Every image with a coordinator backend links the API and the code
  reader (CRC, AES-MMO, the text forms): since API 1.11 also the images on
  the zigbee-rs NCP alone (the Thread BR board's, the lite edition's):
  about 20 KB of code there (a host build of the app on ZRHP alone at the
  firmware's `opt-level = "z"` with LTO: 13.6 KB the API module and the
  code reader, 6.8 KB the ZRHP backend's part). The web UI's
  module (1.5 KiB compressed) is in every image, hidden without
  `install_codes`.

## ZRHP (zigbee-rs NCP)

The zigbee-rs NCP's install keys, as the zigbee-rs ZRHP specification
defines them. The protocol crate the hub pins (`zigbee-zrhp`) predates
them: `hub_ncp::install_key` defines them, to be replaced by the crate's
own after its next revision bump.

- Capability bit 27 `INSTALL_KEYS` (`ncp_caps` of `SYS_NEGOTIATE`) and
  capacity 22 `INSTALL_KEY_TABLE`, the entries the NCP holds (8).
- `SEC_SET_INSTALL_KEY` (0x040B, SECURITY group, endpoint ZIGBEE):
  `ieee` (8, wire order, as every ZRHP IEEE field), `key` (16, the derived
  link key: the hub checks and hashes the code, the NCP needs no AES-MMO),
  `ttl_s` (u32, little-endian). `ttl_s` 1–86 400 adds or replaces the
  device's entry (a new key and expiry, not admitted); 0 removes it
  (`SUCCESS` also when there is none). The response is the status:
  `INVALID_PARAMETER` (an IEEE of all zeros or ones, `ttl_s` over
  86 400, a zero key), `NO_SPACE` (the table is full), `INVALID_STATE`
  (the network is not up), `UNSUPPORTED_COMMAND` (no capability).
- The trust center admits a device associating with an entry for its IEEE
  (directly or through any router) with the network key's Transport-Key
  under the entry's key. The entry stays until the device verified a
  unique trust center link key, it expires or it is removed; a removal or
  expiry never affects a device that joined already, but the key the entry
  left behind admits no later association while joining is open to install
  codes only (the code is added again for that). A device that never
  answers its Transport-Key (a wrong code, for example) is dropped after
  the join timeout (15 s) instead of being sent the key again.
- `NWK_PERMIT_JOIN` flags bit 1: for that window only devices with an
  entry are admitted, the others are refused (`EVT_DEVICE_JOINED`
  decision 1); the policy ends when the window closes or a
  `NWK_PERMIT_JOIN` without the bit is accepted. NCP images without the
  capability ignore the bit.
- RAM only: an NCP reset, `NWK_LEAVE_RESET`, a formation or a restore drop
  every entry.

What the hub does (`hub_ncp`: `Hub::install_code_*`, the resume, the
coordinator's pump):

| When | The hub |
|---|---|
| `network/install_code/add` | refuses a code beyond the NCP's table (8, or capacity 22 if smaller) with `no_space`, without a request; else `SEC_SET_INSTALL_KEY` with the code's `ttl_s`, then keeps the code (device, key, expiry counted from before the request, so the hub's copy never outlives the NCP's). The NCP's own `NO_SPACE` is `no_space` too (it may still hold codes of an earlier hub run) |
| `network/install_code/remove` | `SEC_SET_INSTALL_KEY` with `ttl_s` 0 first, also when the hub holds no copy (a code of an earlier hub run, the NCP not restarted since; an absent entry is `SUCCESS`); the hub's copy goes once the NCP confirmed (`removed`: whether the hub held one). On an error the copy stays and the request can be repeated |
| A code expires | it goes from the hub's table (looked at once a second and at every request); the NCP drops its copy by its own `ttl_s`: nothing is sent |
| `EVT_DEVICE_JOINED` decision 0, not a secured rejoin | the code is `admitted` |
| The device's Device_annce (`EVT_APS_DATA_INDICATION`, ZDO 0x0013) | the code is used up: it goes, and `SEC_SET_INSTALL_KEY` with `ttl_s` 0 (its answer not awaited) |
| The resume after every NCP restart (a new NCP cookie; the network owned and up) | each waiting code again with its remaining time (before the joining window), then the open window's remainder, with flags bit 1 if it was open to install codes only. A resync with the same NCP instance replays nothing: its table is intact. An NCP that now lacks the capability: the codes are dropped and a window open to install codes only is not reopened (warnings) |
| `network/reset`, `network/form`, `network/restore` | every code goes (the NCP drops its table) |
| `network/permit_join` `install_code_only` | `unsupported` without capability bit 27 and `invalid_value` without a code waiting, at once (nothing sent); else flags 0x03 (trust center significance, install codes only) for the window, on the whole network or one router; any accepted request without it ends the policy (flags 0x01) |
| `hub/info` `maintenance` | `install_codes` and `install_code_only` with capability bit 27 |

Codes and keys appear in no log line (the hub logs the device and the
time), no answer and no `Debug` output of the request.

Firmware: a zigbee-rs NCP image with capability bit 27: NCP 0.1.8 or
newer. Validation: simulator-tested (the `hub-ncp` simulated NCP
models the capability, the statuses, the trust center's choice of key,
the install-codes-only refusal and the table's loss at a restart) and
lab-tested with an nRF52840 NCP image that has the command (see
"Hardware" below).

## Testing

- `hub-coord`: CRC and AES-MMO vectors (Zigbee R22 §C.5.1/§C.5.2, AN1089,
  Silicon Labs' install-code example), every code length, every text form
  and its refusals, the pending table. AES-128 is a compact byte-wise
  implementation of its own (FIPS-197 C.1 vector; the S-box computed at
  build time): a few hundred bytes in the firmware instead of the `aes`
  crate's tens of kilobytes, as speed does not matter here.
- `hub-ezsp`, `hub-znp`, `hub-ncp`: the simulated NCPs model the trust
  center's choice of key (`tc_admits`): the device with a code reads the
  network key only with its code's key, another device with the
  well-known key, and with install codes only it is refused; expiry,
  removal and the join's use of the code; the MT frame layouts; ZRHP: the
  `SEC_SET_INSTALL_KEY` bytes, its statuses, the table's limit, the replay
  of the codes and of a window open to install codes only after an NCP
  restart, the removal at the Device_annce, the NCP's own expiry, a
  removal the NCP refused (the hub's copy kept, the retry sent) and one of
  a code the hub holds no copy of (sent all the same), and an NCP without
  capability bit 27 (also one that restarts as such an image).
- `hub-app`: the API on every backend (`tests_backends.rs`); on ZRHP also
  a refused device in the network log, the replay after an NCP restart,
  the code used up at the Device_annce, and `unsupported` from an NCP
  without capability bit 27.

Hardware: on a CC2652P stick with Z-Stack 3.x.0 20250321 (the Linux
daemon on macOS, `--backend znp`) `APP_CNF_BDB_ADD_INSTALLCODE` format 2,
`APP_CNF_BDB_SET_JOINUSESINSTALLCODEKEY` on and off and the removal
(`ZDO_REMOVE_LINK_KEY`) answer SUCCESS through the API (add, list, joining
open to install codes only, close, remove; the refusals of a bad CRC and of
an install-codes-only window without a code); no device with an install
code has joined it yet (none at hand).

ZRHP: the Linux hub with an nRF52840 NCP image that has capability bit 27
and a zigbee-rs router built with the public example install code
(AN1089). An install-codes-only window refused the router without a code;
with its code it joined, through a router and directly, and a sniffer
showed its network key's Transport-Key under the install-code key on both
hops; the code was used up at its announcement; after an NCP restart the
hub gave the waiting code and the window's remainder again. Not yet tried
with a commercial device's printed code.

EZSP is tested on its simulator only. The simulators follow the vendors'
documented behaviour and the zigbee-rs ZRHP specification.
