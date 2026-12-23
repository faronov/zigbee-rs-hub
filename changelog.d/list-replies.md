### Fixes

- **Hubs without PSRAM no longer restart when the catalog is searched on the
  web page**: every stored definition was decoded to list their names.
- **Hubs without PSRAM no longer run out of memory over a few large groups.**
  When a device woke up, a copy of every group it was still to join was made
  at once, whether anyone was connected or not. The hub now makes one at a
  time, and saves groups and bindings one at a time.
- **Hubs without PSRAM need far less memory for the groups, the bindings, a
  device's details, the reporting defaults and the network log**, which were
  made as one piece of 5 to 15 times the reply's size (16 groups of 24
  members: 219 KB). They are sent piece by piece now. The replies are the
  same.
