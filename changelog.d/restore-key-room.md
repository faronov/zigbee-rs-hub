### New

- A restore, an import or a move to another radio says beforehand when the
  radio cannot keep the link keys of all devices, and goes on only when you
  accept it. A zigbee-rs radio up to NCP 0.1.13 keeps 64 keys: **update the
  radio to 0.1.14 before you restore a larger network.** The answer names the
  devices without a key: they keep working, but may have to be paired again
  when they lose the network.
- The last backup with all link keys stays on the hub beside the newer ones
  as long as these lack keys. *Last automatic backup* offers it too.
- `hubctl import` has `--confirm-fewer-keys`. API 1.19.

### Fixes

- When the link to a zigbee-rs radio is reset while it writes a restored
  network, the hub finds out that the restore was done instead of reporting
  a failure.
- A restore onto a Z-Stack radio counted link keys as restored whose device
  or entry had no place in the radio's tables.
- A backup that lists a device twice is refused.
