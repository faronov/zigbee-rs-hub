### Fixes

- **On demand, a shard fetched for one device is fetched again at once for
  another**: a device paired within the hour whose definition is in a shard
  the hub had just fetched for another model (or for the device's previous
  identity) waited up to an hour for it and was configured generically
  first. Only a shard whose download failed waits for its hourly retry,
  and a shard a run had not downloaded yet when it rechecked the mirror's
  manifest is no longer held back with it. A device whose definition the
  hub already keeps resolves from it without a fetch
  ([docs/device-support.md](docs/device-support.md#93-on-demand-fetch)).
- **On demand, a definition the hub has no room for is retried**: a newer
  release's renewal, a better match than the one that fit, or the second
  of two that do not fit together. The shard stays `stale` (in
  `catalog/status` too) and the hub fetches it again at most hourly; a
  record stored from the shard is no longer evicted by the next one, so a
  full area settles.
- **A reporting retry parked for a sleepy IAS zone keeps its tries and its
  place** when the zone's enrollment goes again (a coordinator change)
  before the failed configure's backoff ends: it goes right after the
  enrollment instead of being dropped and retried later from the start.
