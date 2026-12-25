### Changes

- **More free memory on the lite edition** (`zrh-lite`, `zrh-lite-znp`:
  HamGeek HMG-01 Plus): as on `zrh-gw03`, devices, entities and
  definitions are kept in the ESP32's IRAM as far as they fit. With 24
  devices of different models `zrh-lite` 0.7.5 did not start on a test
  board; now 78 KB stay free at the lowest point. The hub uses one core for
  it. The device limits stay 25 and 33. See
  [iram-heap.md](https://github.com/faronov/zigbee-rs-hub/blob/main/docs/iram-heap.md).
