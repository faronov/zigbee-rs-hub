### Fixes

- **A radio swap keeps a sleepy device that the old radio didn't list as
  its child** (#376). An EmberZNet NCP's child table can lack a sleepy
  device that still polls it. The backup then had the device without a
  short address and not as a child, so the zigbee-rs NCP that took the
  network over served none of its polls. Backups now take a missing short
  address from the hub's device list. Where the coordinator is the only
  parent a device can have (no router, and no device of unknown type, in
  the hub's list or the radio's), the hub's sleepy end devices are written
  as the coordinator's children, and the next radio serves their polls at
  once. End devices whose receiver stays on (or not known to sleep) are
  written as before: a backup's child is restored as a sleepy one.
