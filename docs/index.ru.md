[English](index.md) | **Русский**
<!-- source: index.md sha256:e3b0c44298fc -->

# Документация
<!-- source: #documentation sha256:71b2c1326017 -->

Начните с [README](../README.ru.md). Здесь перечислено всё остальное.

## С чего начать
<!-- source: #getting-started sha256:cfc7e11278bf -->

- [Первые шаги](getting-started.ru.md): что знать перед прошивкой,
  установка по шагам, обновления и устройства.
- [Поддерживаемое оборудование](hardware.ru.md): все платы и хосты
  подробно.
- [Установка и первая настройка](setup.ru.md): веб-прошивальщик,
  настройка Wi-Fi, API-токен.
- [Интеграция с Home Assistant](home-assistant.ru.md)
- [Переход с Zigbee2MQTT или ZHA](migration.ru.md) без повторного
  подключения устройств.
- [Обновление хаба, его радио и устройств](updating.ru.md)
- [Compatibility and recovery](compatibility.md) (на английском): что
  запускалось на каком образе и как вернуться назад.

## Платы
<!-- source: #boards sha256:90736df75a88 -->

- [Плата Espressif Thread Border Router / Zigbee Gateway](thread-br-board.ru.md)
- [SONOFF Dongle Max](dongle-max.ru.md)
- [SONOFF Zigbee Bridge Pro Gen2 (ZBBridge-PR2)](sonoff-zbbridge-pr2.ru.md)
- [HamGeek HMG-01 Plus](hmg01-plus.ru.md)
- [SONOFF Zigbee Bridge Pro](zbbridge-pro.ru.md)
- [AVATTO GW90-TI](avatto-gw90.ru.md)
- [eWeLink ZB-GW03](zb-gw03.ru.md)
- [Egony S3-MG21](egony-s3-mg21.ru.md)
- [SONOFF Dongle Max CC2674P10 (Dongle-MP10)](sonoff-dongle-mp10.ru.md)
- [Серия LilyGO T-ETH](lilygo-t-eth.ru.md)
- [ESP32-S31](esp32-s31.ru.md)
- [Linux, Docker и дополнение Home Assistant](linux.ru.md)
- [Lite-редакция](lite-edition.ru.md): шлюзы на ESP32 с 4 МБ без PSRAM.
- [Профиль без PSRAM](no-psram.ru.md)
- [Короткие вызовы в образах для 4 MB](short-calls.ru.md) (`tbr-hub-4mb`, `tbr-hub-4mb-opi`)
- [IRAM ESP32 как вторая куча](iram-heap.ru.md) (`zrh-gw03`, `zrh-lite`, `zrh-lite-znp`)
- [Профили прошивки и бэкенды координатора](coordinator-profiles.ru.md)

## Возможности
<!-- source: #features sha256:7bc7980b0c65 -->

- [MQTT (совместимо с Zigbee2MQTT)](mqtt.ru.md)
- [Мост Matter (экспериментально)](matter-bridge.ru.md)
- [Удалённое радио по TCP](remote-radio.ru.md)
- [Карта сети](network-map.ru.md)
- [Здоровье сети](network-health.ru.md)
- [Install code](install-codes.ru.md)
- [Zigbee OTA для ваших устройств](ota.ru.md)
- [Отчёты о сбоях](crash-reports.ru.md)

## Обновления и безопасность
<!-- source: #updates-and-security sha256:73db36e625aa -->

- [Safeboot: updater хаба](safeboot.ru.md)
- [Подпись релизов](release-signing.ru.md)
- [Обновление радио zigbee-rs по его собственному каналу](ncp-update.ru.md)

## Для разработчиков
<!-- source: #for-developers sha256:f4e25d20ba08 -->

- [Сборка и выпуск релизов](building.ru.md)
- [Непрерывная интеграция: что запускает pull request](ci.ru.md)
- [Архитектура и заметки разработчика](architecture.ru.md)
- [WebSocket API](api.ru.md)
- [Спецификация поддержки устройств](device-support.ru.md)
- [zdef и zdefc](zdef.ru.md)
- [Граница бэкенда координатора](coordinator-boundary.ru.md)
- [Бэкенд EZSP](ezsp-backend.ru.md), [бэкенд ZNP](znp-backend.ru.md) и [бэкенд ZiGate](zigate-backend.ru.md) (Linux, экспериментально; [тестовый комплект для шлюзов с JN5169](zigate-gateways.ru.md), [без резервной копии](zigate-gateways-flash.ru.md))
- RFC: [0001 декларативные описания плат](rfc/0001-declarative-board-definitions.ru.md),
  [0002 перенос устройств между хабами](rfc/0002-device-migration-between-hubs.ru.md)
- [Участие в разработке: фрагменты журнала, реестры, конфликты слияния](../CONTRIBUTING.ru.md)
- [Перевод документации](TRANSLATING.ru.md)
