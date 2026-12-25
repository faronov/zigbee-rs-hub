### Fixes

- **A device pairs again at the first attempt after a network restore**
  (#494). After a restore onto a zigbee-rs radio, a device that was reset to
  factory settings and paired again without being removed first failed its first
  attempt. The backup now says which keys were negotiated; only the others, such
  as an install code's, keep binding the device to its old key. This needs a
  backup made by this version. The first attempt can still fail with an older
  backup, with one from Zigbee2MQTT or ZHA, and for the devices of a radio that
  an older version restored. Then wait half a minute and try again, or remove
  the device first
  ([docs/install-codes.md](docs/install-codes.md#how-it-works)).
