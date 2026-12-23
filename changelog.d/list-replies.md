### Fixes

- **Hubs without PSRAM no longer run out of memory over the groups, the
  bindings or a device's details**: `groups/list`, `bindings/list`,
  `gp/bindings/list` and `devices/diagnostics` were made as one piece that
  took 5 to 15 times the reply's size: with 16 groups of 8 members about 100
  KB, for one device with many endpoints 50 KB. They are sent piece by piece
  now and need 5 to 10 KB however long they are (a device with many
  endpoints 24 KB). So does the network log the web page asks for each time
  it is opened. The replies are the same.
- **Hubs without PSRAM no longer run out of memory when the catalog is
  searched on the web page**: every stored definition was decoded to list
  their names.
- **Hubs without PSRAM need less memory while groups are changed.** With 24
  devices, making groups of 12 could restart the hub.
