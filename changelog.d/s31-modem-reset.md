### Fixes

- **ESP32-S31: the radio is reset at every start.** On a related chip (ESP32-H2) weak Zigbee devices were hardly heard after the chip had restarted itself, for example after an update. The S31 lacks the same step in Espressif's software, so the hub does it now. Whether the S31 had the fault was not measured ([docs/esp32-s31.md](docs/esp32-s31.md#the-modem-after-a-restart)).
