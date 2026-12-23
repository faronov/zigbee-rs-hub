### Changes

- **Less heap to find a device's definition**: the hub compares the
  definitions that match a device by their match clauses, priority and
  revision, read one at a time, and decodes only the one it chooses,
  without a second copy of it. The peak of a device's resolution is
  37–41 % lower for a TS011F plug and a TS0601 radiator valve. The
  definition chosen is the same
  ([docs/device-support.md](docs/device-support.md#91-bank-format)).
