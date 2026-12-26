### New

- A restore, an import or a move to another radio says beforehand when the
  radio cannot keep the link keys of all devices, and goes on only when you
  accept it. It also asks when it cannot find out how many the radio keeps (a
  Z-Stack stick that never had a network). A zigbee-rs radio up to NCP 0.1.13
  keeps 64 keys: **update the radio to 0.1.14 before you restore a larger
  network.** The answer names the devices without a key: they keep working, but
  may have to be paired again when they lose the network.
- The last backup with all link keys stays on the hub beside the newer ones
  as long as these lack keys. *Last automatic backup* offers it too.
- After an update of the radio's firmware the hub puts the network back by
  itself only when no link key is lost. Else the radio's page says how many
  fit, and *Restore network* goes on after you confirm it.
- `hubctl import` has `--confirm-fewer-keys`. API 1.19.

### Fixes

- When the link to a zigbee-rs radio is reset while it writes a restored
  network, the hub finds out that the restore was done instead of reporting
  a failure. When the radio does not show it, the hub says that the result is
  not known, never that nothing was changed, and keeps the restore as not
  finished (`restore_pending`).
- After a change of the radio a restore that did not finish no longer counts as
  done only because the radio has the same network.
- A restore sent in parts belongs to the connection that sends it and is
  dropped when that closes or after 10 minutes, as an import.
- A restore onto a Z-Stack radio counted link keys as restored whose device
  or entry had no place in the radio's tables.
- A backup that lists a device twice is refused.
