**English** | [Русский](index.ru.md)

# Documentation

Start with the [README](../README.md). This page lists everything else.

## Getting started

- [Getting started](getting-started.md): what to know before you flash,
  the first steps in detail, updates and devices.
- [Supported hardware](hardware.md): every board and host, in detail.
- [Installing and first setup](setup.md): the web flasher, Wi-Fi setup,
  the API token.
- [Home Assistant integration](home-assistant.md)
- [Migrating from Zigbee2MQTT or ZHA](migration.md), without pairing your
  devices again.
- [Updating the hub, its radio and your devices](updating.md)
- [Compatibility and recovery](compatibility.md): what has run on which
  image, and the ways back.

## Boards

- [Espressif Thread Border Router / Zigbee Gateway board](thread-br-board.md)
- [SONOFF Dongle Max](dongle-max.md)
- [SONOFF Zigbee Bridge Pro Gen2 (ZBBridge-PR2)](sonoff-zbbridge-pr2.md)
- [HamGeek HMG-01 Plus](hmg01-plus.md)
- [SONOFF Zigbee Bridge Pro](zbbridge-pro.md)
- [AVATTO GW90-TI](avatto-gw90.md)
- [eWeLink ZB-GW03](zb-gw03.md)
- [Egony S3-MG21](egony-s3-mg21.md)
- [SONOFF Dongle Max CC2674P10 (Dongle-MP10)](sonoff-dongle-mp10.md)
- [LilyGO T-ETH series](lilygo-t-eth.md)
- [ESP32-S31](esp32-s31.md)
- [Linux, Docker and the Home Assistant add-on](linux.md)
- [Lite edition](lite-edition.md): 4 MB ESP32 gateways without PSRAM.
- [No-PSRAM profile](no-psram.md)
- [Short calls in the 4 MB images](short-calls.md) (`tbr-hub-4mb`, `tbr-hub-4mb-opi`)
- [The ESP32's IRAM as a second heap](iram-heap.md) (`zrh-gw03`, `zrh-lite`, `zrh-lite-znp`)
- [Firmware profiles and coordinator backends](coordinator-profiles.md)

## Features

- [MQTT (Zigbee2MQTT-compatible)](mqtt.md)
- [Matter bridge (experimental)](matter-bridge.md)
- [Remote radio over TCP](remote-radio.md)
- [Network map](network-map.md)
- [Network health](network-health.md)
- [Install codes](install-codes.md)
- [Zigbee OTA for your devices](ota.md)
- [Crash reports](crash-reports.md)

## Updates and security

- [Safeboot: the hub's updater](safeboot.md)
- [Release signing](release-signing.md)
- [Updating a zigbee-rs radio over its own link](ncp-update.md)

## For developers

- [Building and releasing](building.md)
- [Continuous integration: what a pull request runs](ci.md)
- [Architecture and development notes](architecture.md)
- [WebSocket API](api.md)
- [Device support specification](device-support.md)
- [zdef and zdefc](zdef.md)
- [Coordinator backend boundary](coordinator-boundary.md)
- [EZSP backend](ezsp-backend.md), [ZNP backend](znp-backend.md) and [ZiGate backend](zigate-backend.md) (Linux, experimental; [JN5169 gateways test kit](zigate-gateways.md), [without a backup](zigate-gateways-flash.md))
- RFCs: [0001 declarative board definitions](rfc/0001-declarative-board-definitions.md),
  [0002 device migration between hubs](rfc/0002-device-migration-between-hubs.md)
- [Contributing: changelog fragments, registries, merge conflicts](../CONTRIBUTING.md)
- [Translating the documentation](TRANSLATING.md)
