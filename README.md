**English** | [Русский](README.ru.md)

# zigbee-rs-hub

Turns a Zigbee gateway into a complete Zigbee hub with its own web page. No
computer with Zigbee2MQTT or ZHA is needed. It works with
[Home Assistant](docs/home-assistant.md) without MQTT, and with
[MQTT](docs/mqtt.md) in Zigbee2MQTT's format if you want it. The hub also runs
on [Linux](docs/linux.md) and as a Home Assistant add-on.

[![The hub's web page: the devices](docs/images/ui/devices.png)](docs/getting-started.md#screenshots)

## Supported hardware

The name leads to the guide for the board.

| Gateway | Installation | Status |
|---|---|---|
| [Espressif Thread Border Router / Zigbee Gateway board](docs/thread-br-board.md) | web flasher | 🟢 |
| [SONOFF Dongle Max (Dongle-M)](docs/dongle-max.md) | web flasher or SONOFF's web page | 🟢 |
| [SONOFF Zigbee Bridge Pro Gen2 (ZBBridge-PR2)](docs/sonoff-zbbridge-pr2.md) | web flasher | 🟢 |
| [SONOFF Zigbee Bridge Pro, first generation (ZBBridge-P)](docs/zbbridge-pro.md) | USB-UART adapter | 🟡 |
| [HamGeek HMG-01 Plus](docs/hmg01-plus.md) | web flasher | 🟡 |
| [AVATTO GW90-TI](docs/avatto-gw90.md) | web flasher | 🟡 |
| [eWeLink ZB-GW03](docs/zb-gw03.md) | USB-UART adapter, soldering | 🟡 |
| [Egony S3-MG21](docs/egony-s3-mg21.md) | web flasher | 🟡 with V5LAN rev1.1S, else ⚪ |
| [SONOFF Dongle Max CC2674P10 (Dongle-MP10)](docs/sonoff-dongle-mp10.md) | web flasher | 🟡 |
| [LilyGO T-ETH series](docs/lilygo-t-eth.md) with a CC2652 module | USB-UART adapter, not released yet | ⚪ |
| [Espressif ESP32-S31 board](docs/esp32-s31.md) | build from source | 🧪 |
| [Linux PC](docs/linux.md) | download or Docker, plus a Zigbee adapter | 🟢 |
| [OpenWrt routers](https://github.com/faronov/openwrt-zigbee-rs-hub#readme) | `opkg` or `apk`, plus a Zigbee adapter | 🧪 QEMU only |
| [Raspberry Pi, Home Assistant add-on](docs/linux.md) | the same program, plus a Zigbee adapter | ⚪ |

🟢 tested · 🟡 works for at least one user · ⚪ not tried yet · 🧪 experimental

Zigbee radios it has run with: Texas Instruments CC2652P (Z-Stack), Silicon Labs
EFR32 (EmberZNet or zigbee-rs), Nordic nRF52840 (zigbee-rs), Espressif ESP32-H2
(zigbee-rs), NXP JN5169 (ZiGate). [Adapters](docs/linux.md#radios)

## Quick start

1. **Back up the gateway's own firmware.** It is your only way back. The guide
   for your board shows how.
2. **Install the hub** with the
   [web flasher](https://faronov.github.io/zigbee-rs/flasher/) in Chrome or
   Edge, or as your guide says.
3. **Connect it:** plug in the network cable, or join the hub's own Wi-Fi
   `zrh-…` with your phone and choose your network (Thread Border Router board:
   **Set up Wi-Fi** in the flasher's
   [console](https://faronov.github.io/zigbee-rs/flasher/console/)).
4. **Open the hub's page**, click **Get the token with the hub's button** and
   hold the button on the hub for 3 to 10 seconds.
5. **Add your devices** with **Permit join**. Or
   [move your network](docs/migration.md) from Zigbee2MQTT or ZHA without
   pairing again.
6. **Home Assistant:** install the
   [integration](https://github.com/faronov/ha-zigbee-rs-hub).

[Every step in detail](docs/getting-started.md) · [Updates](docs/updating.md)

## A look inside

| | |
|---|---|
| [![Network map](docs/images/ui/map.png)](docs/network-map.md)<br>Which devices hear each other | [![A device](docs/images/ui/device.png)](docs/images/ui/device.png)<br>One device and its settings |
| [![Network health](docs/images/ui/health.png)](docs/network-health.md)<br>Network health and weak links | [![Setup from the phone](docs/images/ui/setup.png)](docs/setup.md)<br>Wi-Fi setup from your phone |

## Report a problem

[Something does not work](https://github.com/faronov/zigbee-rs-hub/issues/new?template=bug-report.yml) ·
[a device is not supported](https://github.com/faronov/zigbee-rs-hub/issues/new?template=device-support.yml) ·
[the hub on your board](https://github.com/faronov/zigbee-rs-hub/issues/new?template=hardware-report.yml)

## More

- [All documentation](docs/index.md)
- [Ways back and recovery](docs/compatibility.md)
- [What's new](https://github.com/faronov/zigbee-rs-hub/releases)
- [Building it yourself](docs/building.md), [contributing](CONTRIBUTING.md)

License: MIT or Apache 2.0. Icons:
[Material Design Icons](https://pictogrammers.com/library/mdi/) by
Pictogrammers, Apache 2.0.
