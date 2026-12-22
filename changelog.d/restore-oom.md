### Fixes

- **Hubs without PSRAM boot again with many devices**: restoring the devices
  at the start queued a message for each of their entities, only to drop them
  all. A zrh-gw03 on Wi-Fi with 16 devices or more ran out of memory at every
  start and stayed in the updater.
- **Losing the radio no longer uses up the memory**: devices that become
  unavailable together do so over several seconds instead of all at once.
