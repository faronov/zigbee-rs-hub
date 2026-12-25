### New

- **Green Power with EmberZNet and Z-Stack radios**: batteryless switches
  and sensors can be paired, used and bound to lights with these radios as
  well, not only with a zigbee-rs one. The Zigbee stack that handles them
  runs on the hub. A Z-Stack radio does not hear Green Power devices itself:
  a router with a Green Power proxy has to be near them, and the pairing
  dialog says so. After a change from a zigbee-rs radio to one of these, or
  back, Green Power devices have to be paired again; the hub marks them
  ([docs/device-support.md](docs/device-support.md#131-division-of-work-with-the-ncp)).
- **Backups say what they leave out.** The pairings of Green Power devices are
  in no network backup. The backup now names these devices, and the web page
  tells you before a restore that they have to be paired again on another hub
  or radio.

### Fixes

- Green Power settings you change (`gp/config`) are kept over a restart and
  written to the radio in every session, again until it confirms them. Before, a
  restart of the radio brought its defaults back while the hub showed yours.
- With the sink on the hub, removing a Green Power device deletes its bindings,
  then its record, before the removal is confirmed. If the store refuses, the
  removal fails and can be repeated.
- The Green Power window opens only when joining would: not with too little
  memory, and with an unavailable store only after you confirm it. It closes
  when memory runs low.
- The frame history and the frame subscription show of raw Green Power
  commands only which command it was and its length: they can carry a key.
