### Fixes

- **Security: the API no longer returns the keys of Green Power devices.** On
  a radio whose key export is unlocked, `gp/devices/list` included the key of
  a secured switch, so anyone with an API session could read it. The record
  now says only whether the hub has the key (`sink.has_key`).
