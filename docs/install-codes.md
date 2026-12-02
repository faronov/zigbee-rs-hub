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
  `network/permit_join` `install_code_only` (API 1.10,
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

Joining is opened as always (`network/permit_join`). By default every
device may join: the one with an install code with its key, the others
with the well-known key. With `install_code_only` the trust center admits
only devices that have a code waiting, for that window (refused when none
waits); the policy ends with the window.

| | EZSP (EmberZNet 7.x/8.x, EZSP 13–18) | ZNP (Z-Stack 3.x.0) | ZRHP (zigbee-rs NCP) |
|---|---|---|---|
| Key to the trust center | `importTransientKey(eui64, key)` (frame 0x0111; the SDK's transient key table) while joining is open: imported when a window opens, before the well-known key's wildcard entry (so that the device's own entry is found), and at once when a code is added during a window; the NCP drops transient keys 300 s after their import (`TRANSIENT_KEY_TIMEOUT_S`) and when joining closes (`clearTransientLinkKeys`) | `APP_CNF_BDB_ADD_INSTALLCODE` (0x2F 0x04) with format 2, the derived key, at once (Z-Stack keeps it in its TCLK table, NV): format 1, the code with its CRC, takes 16-byte codes only | not supported: `hub/info` has no `install_codes`, the requests answer `unsupported` |
| Install codes only | trust center policy `ALLOW_JOINS \| ALLOW_UNSECURED_REJOINS \| JOINS_USE_INSTALL_CODE_KEY` (0x13) and no wildcard key | `APP_CNF_BDB_SET_JOINUSESINSTALLCODEKEY` (0x2F 0x06) on, off when the window closes or ends (also cleared by an NCP reset) | `unsupported` |
| Removal, expiry | the transient key table rebuilt without it while joining is open | `ZDO_REMOVE_LINK_KEY` (clears the TCLK entry and its install code entry) | — |
| The device admitted (`trustCenterJoinHandler`, `ZDO_TC_DEV_IND`) | the code stays `admitted`, its transient key in every window | the code stays `admitted`; its entry is never erased from then on (it may be the device's link key), also when the code is removed or expires | — |
| Its Device_annce | the code is used up; its transient key goes when joining closes | the code is used up; the entry is the device's link key now and stays | — |
| `hub/info` `maintenance` | `install_codes`, `install_code_only` | `install_codes`, `install_code_only` | — |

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
- Images without an EZSP or ZNP backend (the Thread BR board's, on the
  zigbee-rs NCP) link none of it: the requests answer `unsupported`. The
  web UI's module (1.5 KiB compressed) is in every image, hidden without
  `install_codes`.

## ZRHP: follow-up for zigbee-rs

The zigbee-rs NCP (ZRHP) has no command for a device's install-code key,
and its trust center (`zigbee-bdb`, `trust_center.rs` in zigbee-rs) was not
available to this change for review, so ZRHP reports no `install_codes`
capability. The design for the follow-up:

1. **ZRHP**: a security command `SEC_SET_INSTALL_KEY` {`ieee` (8, wire
   order), `key` (16, the derived key: the host checks and hashes the code,
   so the NCP needs no AES-MMO), `ttl_s` (u16, 0 removes the entry)} with
   status `SUCCESS`, `NO_SPACE` (table full), `INVALID_PARAMETER`, and a
   capability bit `INSTALL_CODES` (plus `INSTALL_CODES_ONLY` for the policy
   flag: `NWK_PERMIT_JOIN` flags bit 1, "admit devices with an install key
   only").
2. **Trust center**: a small admission table (4–8 entries: IEEE, key,
   expiry) consulted when a device joins: an entry for the joiner's IEEE
   makes the trust center encrypt the network key's Transport-Key with that
   key instead of `ZigBeeAlliance09`; with the policy flag, a joiner
   without an entry is refused. The entry is dropped once the device
   verified its link key (or at its expiry), and the derived key becomes
   the device's provisional TC link key until the Zigbee 3.0 key exchange
   replaces it. RAM only: nothing in flash, so a reset drops the codes (the
   host adds them again in its next session).
3. **Hub**: `hub-ncp`'s `NetworkAdmin::install_code_add/remove` map to the
   command (the host keeps `PendingCodes` and replays them after an NCP
   restart, as it replays groups), and the capability bits to
   `Capabilities::install_codes`.

## Testing

- `hub-coord`: CRC and AES-MMO vectors (Zigbee R22 §C.5.1/§C.5.2, AN1089,
  Silicon Labs' install-code example), every code length, every text form
  and its refusals, the pending table. AES-128 is a compact byte-wise
  implementation of its own (FIPS-197 C.1 vector; the S-box computed at
  build time): a few hundred bytes in the firmware instead of the `aes`
  crate's tens of kilobytes, as speed does not matter here.
- `hub-ezsp`, `hub-znp`: the simulated NCPs model the trust center's choice
  of key (`tc_admits`): the device with a code reads the network key only
  with its code's key, another device with the well-known key, and with
  install codes only it is refused; expiry, removal and the join's use of
  the code; the MT frame layouts.
- `hub-app`: the API on every backend (`tests_backends.rs`).

Hardware: on a CC2652P stick with Z-Stack 3.x.0 20250321 (the Linux
daemon on macOS, `--backend znp`) `APP_CNF_BDB_ADD_INSTALLCODE` format 2,
`APP_CNF_BDB_SET_JOINUSESINSTALLCODEKEY` on and off and the removal
(`ZDO_REMOVE_LINK_KEY`) answer SUCCESS through the API (add, list, joining
open to install codes only, close, remove; the refusals of a bad CRC and of
an install-codes-only window without a code). No device with an install
code has joined yet (none at hand), and EZSP is tested on the simulator
only; the simulators follow the vendors' documented behaviour.
