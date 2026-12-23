### Fixes

- **Security: the API no longer returns the keys of Green Power devices.** On
  a radio whose key export is unlocked, `gp/devices/list` included the key of
  a secured switch, so anyone with an API session could read it. The record
  no longer has it.
