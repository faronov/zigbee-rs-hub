[English](README.md) | **Русский**
<!-- source: README.md sha256:e3b0c44298fc -->

# zigbee-rs-hub
<!-- source: #zigbee-rs-hub sha256:a6ab9a4df04d -->

Превращает Zigbee-шлюз в полноценный Zigbee-хаб со своей веб-страницей.
Компьютер с Zigbee2MQTT или ZHA не нужен. Работает с
[Home Assistant](docs/home-assistant.ru.md) без MQTT, а при желании и с
[MQTT](docs/mqtt.ru.md) в формате Zigbee2MQTT. Хаб работает также на
[Linux](docs/linux.ru.md) и как дополнение Home Assistant.

[![Веб-страница хаба: устройства](docs/images/ui/devices.png)](docs/getting-started.ru.md#снимки-экрана)

## Поддерживаемое оборудование
<!-- source: #supported-hardware sha256:0bceacd667a2 -->

Название ведёт к инструкции для платы.

| Шлюз | Установка | Статус |
|---|---|---|
| [Плата Espressif Thread Border Router / Zigbee Gateway](docs/thread-br-board.ru.md) | веб-прошивальщик | 🟢 |
| [SONOFF Dongle Max (Dongle-M)](docs/dongle-max.ru.md) | веб-прошивальщик или веб-страница SONOFF | 🟢 |
| [SONOFF Zigbee Bridge Pro Gen2 (ZBBridge-PR2)](docs/sonoff-zbbridge-pr2.ru.md) | веб-прошивальщик | 🟢 |
| [SONOFF Zigbee Bridge Pro, первое поколение (ZBBridge-P)](docs/zbbridge-pro.ru.md) | USB-UART-адаптер | 🟡 |
| [HamGeek HMG-01 Plus](docs/hmg01-plus.ru.md) | веб-прошивальщик | 🟡 |
| [AVATTO GW90-TI](docs/avatto-gw90.ru.md) | веб-прошивальщик | 🟡 |
| [eWeLink ZB-GW03](docs/zb-gw03.ru.md) | USB-UART-адаптер, пайка | 🟡 |
| [Egony S3-MG21](docs/egony-s3-mg21.ru.md) | веб-прошивальщик | 🟡 с V5LAN rev1.1S, иначе ⚪ |
| [SONOFF Dongle Max CC2674P10 (Dongle-MP10)](docs/sonoff-dongle-mp10.ru.md) | веб-прошивальщик | 🟡 |
| [Серия LilyGO T-ETH](docs/lilygo-t-eth.ru.md) с модулем CC2652 | USB-UART-адаптер, ещё не выпущено | ⚪ |
| [Плата Espressif ESP32-S31](docs/esp32-s31.ru.md) | сборка из исходников | 🧪 |
| [ПК с Linux](docs/linux.ru.md) | скачать или Docker, нужен Zigbee-адаптер | 🟢 |
| [Роутеры с OpenWrt](https://github.com/faronov/openwrt-zigbee-rs-hub/blob/main/README.ru.md) | `opkg` или `apk`, нужен Zigbee-адаптер | 🧪 только в QEMU |
| [Raspberry Pi, дополнение Home Assistant](docs/linux.ru.md) | та же программа, нужен Zigbee-адаптер | ⚪ |

🟢 проверено · 🟡 работает хотя бы у одного пользователя · ⚪ ещё не
запускали · 🧪 экспериментально

Zigbee-радио, с которыми хаб уже работал: Texas Instruments CC2652P (Z-Stack),
Silicon Labs EFR32 (EmberZNet или zigbee-rs), Nordic nRF52840 (zigbee-rs),
Espressif ESP32-H2 (zigbee-rs), NXP JN5169 (ZiGate).
[Адаптеры](docs/linux.ru.md#радио)

## Быстрый старт
<!-- source: #quick-start sha256:95e9b4cac538 -->

1. **Сделайте бэкап (резервную копию) заводской прошивки шлюза.** Другого
   пути назад нет. Как это сделать, написано в инструкции к вашей плате.
2. **Установите хаб**
   [веб-прошивальщиком](https://faronov.github.io/zigbee-rs/flasher/) в Chrome
   или Edge либо так, как написано в инструкции.
3. **Подключите его к сети:** вставьте сетевой кабель или подключитесь
   телефоном к Wi-Fi хаба `zrh-…` и выберите свою сеть (плата Thread Border
   Router: **Set up Wi-Fi** в
   [консоли](https://faronov.github.io/zigbee-rs/flasher/console/)
   прошивальщика).
4. **Откройте страницу хаба**, нажмите **Get the token with the hub's button**
   и удерживайте кнопку на хабе от 3 до 10 секунд.
5. **Добавьте устройства** кнопкой **Permit join**. Или
   [перенесите сеть](docs/migration.ru.md) из Zigbee2MQTT или ZHA без
   повторного подключения.
6. **Home Assistant:** установите
   [интеграцию](https://github.com/faronov/ha-zigbee-rs-hub).

[Все шаги подробно](docs/getting-started.ru.md) · [Обновления](docs/updating.ru.md)

## Как это выглядит
<!-- source: #a-look-inside sha256:ed89430cd5b3 -->

| | |
|---|---|
| [![Карта сети](docs/images/ui/map.png)](docs/network-map.ru.md)<br>Какие устройства слышат друг друга | [![Устройство](docs/images/ui/device.png)](docs/images/ui/device.png)<br>Одно устройство и его настройки |
| [![Здоровье сети](docs/images/ui/health.png)](docs/network-health.ru.md)<br>Здоровье сети и слабые связи | [![Настройка с телефона](docs/images/ui/setup.png)](docs/setup.ru.md)<br>Настройка Wi-Fi с телефона |

## Сообщить о проблеме
<!-- source: #report-a-problem sha256:c37437409e9b -->

[Что-то не работает](https://github.com/faronov/zigbee-rs-hub/issues/new?template=bug-report.yml) ·
[устройство не поддерживается](https://github.com/faronov/zigbee-rs-hub/issues/new?template=device-support.yml) ·
[хаб на вашей плате](https://github.com/faronov/zigbee-rs-hub/issues/new?template=hardware-report.yml)
(можно по-русски)

## Ещё
<!-- source: #more sha256:9cc230bea934 -->

- [Вся документация](docs/index.ru.md)
- [Пути назад и восстановление](docs/compatibility.md) (на английском)
- [Что нового](https://github.com/faronov/zigbee-rs-hub/releases) (на английском)
- [Собрать самому](docs/building.ru.md), [участие в проекте](CONTRIBUTING.ru.md)

Лицензия: MIT или Apache 2.0. Значки:
[Material Design Icons](https://pictogrammers.com/library/mdi/)
(Pictogrammers), Apache 2.0.
