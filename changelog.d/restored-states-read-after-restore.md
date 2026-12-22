### Fixes

- **Restored devices' states are read after a restore**: when a network
  restore (e.g. after switching the radio to the zigbee-rs NCP) or
  `network/registry/adopt` loads the stored devices after the start, the
  hub now reads their unknown or restored states, as after a restart; a
  sleepy device gets the reads at its next poll. Before, the one-time read
  had already run (with no devices) and their values stayed stale until
  the devices reported.
