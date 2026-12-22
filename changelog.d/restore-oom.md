### Fixes

- **Hubs without PSRAM boot again with many devices**: restoring the devices
  at the start queued a message for each of their entities, only to drop them
  all. 0.7.3 on a zrh-gw03 ran out of memory at every start with 12 devices on
  Wi-Fi (10 devices started with 1.2 KB to spare) or 16 on Ethernet, and
  stayed in the updater.
- **Losing the radio no longer uses up the memory**: devices that become
  unavailable together do so one a second (up to 64 devices within about a
  minute, more of them a few a second) instead of all at once.
