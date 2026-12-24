### New

- **Green Power with EmberZNet and Z-Stack radios**: batteryless switches
  and sensors can be paired, used and bound to lights with these radios as
  well, not only with a zigbee-rs one. The Zigbee stack that handles them
  runs on the hub. A Z-Stack radio does not hear Green Power devices itself:
  a router with a Green Power proxy has to be near them, and the pairing
  dialog says so. When a network moves to another radio by backup and restore,
  its Green Power devices go along; one whose key the old radio did not give
  has to be paired again, and the hub marks it
  ([docs/device-support.md](docs/device-support.md#131-division-of-work-with-the-ncp)).

### Fixes

- The Green Power settings (`gp/config`) are kept over a restart and written
  to the radio in every session. Before, a restart of the radio brought its
  defaults back while the hub showed yours.
- **Green Power presses are no longer lost after a restart.** The device's
  frame counter is now stored exactly once a series of presses has ended.
  With a zigbee-rs radio this needs its firmware 0.1.12 or newer. One time,
  right after the update from an older version, presses can still be ignored
  until the old safety margin is used up (up to 63 counter steps, on a keypad
  that counts press and release some 25 to 30 presses).
