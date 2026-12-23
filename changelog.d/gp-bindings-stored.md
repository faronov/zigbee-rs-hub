### Fixes

- **Green Power bindings survive a restart of the hub**: a binding of a
  Green Power switch to a light or group was kept in memory only and was
  gone after every restart or update. Bindings are now stored with the
  network's records, checked in their target devices after the start, and
  part of network backups. Bindings made with 0.7.4 or older are not known
  after the update: create them again. One that a light executes itself
  goes on working in the light, and creating the same binding again takes
  it over
  ([docs/device-support.md](docs/device-support.md#138-gp-bindings-d23)).
