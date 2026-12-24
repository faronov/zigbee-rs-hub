### Changes

- **More free memory on the eWeLink ZB-GW03**: `zrh-gw03` keeps its
  devices, entities and definitions in the ESP32's IRAM as far as they fit,
  which leaves the ordinary memory for the network and the clients. At the
  lowest point about 80 to 100 KB more stay free: 24 devices of different
  models leave 95 KB where 0.7.5 was down to 4, and 33 of them, with which
  0.7.5 does not start, run. The hub uses one core for it, and answers take
  1.05 to 1.4 times as long. The device limit stays 33. `hub/system` and
  Settings › Hub show the second heap apart (`heap.iram`). See
  [iram-heap.md](https://github.com/faronov/zigbee-rs-hub/blob/main/docs/iram-heap.md).

### Known limitations

- **`zrh-gw03` on one core with Ethernet under load is not tested yet.** A
  ZB-GW03 ran a test build over Wi-Fi for 12 hours with two devices.
