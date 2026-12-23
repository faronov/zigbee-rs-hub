### Changes

- **More free memory on the eWeLink ZB-GW03**: `zrh-gw03` keeps its
  devices, entities and definitions in the ESP32's IRAM as far as they fit,
  which leaves the ordinary memory for the network and the clients. With 33
  devices of six models about 100 KB more are free. The hub runs on one
  core for it, and answers take 1.2 to 1.4 times as long. The device limit
  stays 33. `hub/system` shows the second heap apart (`heap.iram`). See
  [iram-heap.md](https://github.com/faronov/zigbee-rs-hub/blob/main/docs/iram-heap.md).

### Known limitations

- **Not tested with a ZB-GW03's own radio yet**: the single-core build of
  `zrh-gw03` was measured on a development board without a radio, and with
  a live zigbee-rs radio in another image. EmberZNet at 115 200 Bd on one
  core and Ethernet under load are still open.
