### Fixes

- **Less memory after a restart with many devices**: once the radio was up,
  the hub asked every restored device for all its unknown states at once,
  and a Tuya device once per entity. On a gateway without PSRAM the waiting
  requests could use up the memory and restart the hub. It now asks one
  device a second, reads each attribute once and sends a Tuya device one
  query; a sleepy device is asked when it wakes. After a radio reset it
  asks again for what is still unknown.
