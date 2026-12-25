### Fixes

- **A restore no longer loses the link keys of large networks**
  (faronov/zigbee-rs#163). A zigbee-rs radio takes the link keys of 64 devices
  with a restore. The hub reported the others and dropped them. Such a device
  worked on, but messages it encrypts with its own key were lost, it could not
  get a new network key, and the next backup no longer had its key. The hub now
  writes the missing keys after the restore, one a second in the background, and
  checks them in the radio's table. A restart goes on with what is missing.
  Backups, another restore, a channel change and a radio update answer "busy,
  N of M keys written" until then.
- **Link keys a radio has no room for stay in the backups.** This also concerns
  EmberZNet and Z-Stack radios with small key tables. The page names these
  devices after a restore, and says before it how many there will be. They
  should be paired again
  ([docs/migration.md](docs/migration.md#what-carries-over)).
- **A restore with many link keys no longer ends "in doubt" on a radio with
  firmware up to 0.1.13.** An ESP32-H2 stored the keys for longer than the hub
  waits for the radio, and the hub gave up although the radio had the network.
  The hub now reads the result from the radio.
