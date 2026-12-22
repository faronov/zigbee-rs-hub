### Fixes

- **On demand, a shard fetched for one device is fetched again at once for
  another**: a device paired within the hour whose definition is in a shard
  the hub had just fetched for another model (or for the device's previous
  identity) waited up to an hour for it and was configured generically
  first. Only a shard whose download failed waits for its hourly retry; a
  device whose definition the hub already keeps resolves from it without a
  fetch ([docs/device-support.md](docs/device-support.md#93-on-demand-fetch)).
- **A reporting retry parked for a sleepy IAS zone keeps its tries and its
  place** when the zone's enrollment goes again (a coordinator change)
  before the failed configure's backoff ends: it goes right after the
  enrollment instead of being dropped and retried later from the start.
