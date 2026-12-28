### Fixes

- The question about lost link keys when a network moves to another kind of radio is right in more cases ([#529](https://github.com/faronov/zigbee-rs-hub/issues/529)):
  - From a zigbee-rs radio to an EmberZNet radio (for example a Dongle Max back on SONOFF's firmware): keys the new radio makes itself from the root key in the backup are no longer counted as lost, and no longer take places in its key table. Keys of install codes get the places first.
  - From an EmberZNet radio to a Z-Stack radio: the hub now asks before the restore, because a Z-Stack radio cannot make these keys. Before, it said nothing. The hub also keeps its last backup from the EmberZNet radio, the only one with the root key, until the devices have new keys.
