### Changes

- **More free memory on the AVATTO GW90-TI** (`zrh-gw90`): as on `zrh-gw03`
  and the lite edition, devices, entities and definitions are kept in the
  ESP32's IRAM as far as they fit. In a test 33 devices of different models
  left 91 KB of the ordinary memory free at the lowest point, 45 KB
  without. The hub uses one core for it. The device limit stays 33. See
  [iram-heap.md](https://github.com/faronov/zigbee-rs-hub/blob/main/docs/iram-heap.md).
