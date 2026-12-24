### Changes

- **A device that leaves the network by itself is removed** (API 1.17), as
  with **Remove**, when it said itself that it does not come back. The event
  `device_removed` then has `reason` `left`. If it joins the same hub again
  (many devices leave when their button pairs them again), it
  is interviewed anew and has its name, options and entity names back; its
  groups and bindings are gone. Radios with Zigbee EmberZNet firmware (EZSP)
  do not tell whether a device comes back, nor does a report from a distant
  router: the device stays, shown as "left the network", with **Force remove**
  ([docs/device-support.md](docs/device-support.md#46-availability)).

### Fixes

- A device removed and paired again at once is no longer dropped from the
  radio by its own removal, and no group or binding request to it stays
  blocked until the hub restarts.
- A late report of a device that is gone is no longer taken for one of the
  device that has its network address now.
- On zigbee-rs radios the network log no longer says `rejoin: false` for a
  leave only a parent router reported: nobody heard whether the device
  rejoins.
