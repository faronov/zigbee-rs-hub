[English](hardware.md) | **Русский**
<!-- source: hardware.md sha256:e3b0c44298fc -->

# Поддерживаемое оборудование
<!-- source: #supported-hardware sha256:a85ccb3f14ac -->

Здесь перечислены все платы и хосты, на которых работает хаб: чипы, радио и
его прошивка, какой образ прошивать, как его установить и что проверено.
Краткая версия — в [README](../README.ru.md#поддерживаемое-оборудование).
Что запускалось на каком образе и как вернуться к стоковой прошивке —
на странице [Compatibility and recovery](compatibility.md) (на английском).

## Платы и хосты
<!-- source: #boards-and-hosts sha256:98cab608cf49 -->

| Оборудование | Хост | Радио / бэкенд | Образ | Установка | Состояние |
|---|---|---|---|---|---|
| Плата Espressif Thread BR / Zigbee Gateway, S3 на 8 MB | ESP32-S3, PSRAM quad или octal | ESP32-H2 (флеш 2 МБ или 4 МБ: [образ NCP для каждого](thread-br-board.ru.md#флеш-h2-2-мб-или-4-мб)), NCP zigbee-rs / ZRHP | `tbr-hub` 8 MB (MQTT, расширенная консоль, Zigbee OTA с хранилищем образов) | веб-прошивальщик | выпущен |
| та же плата, образец S3 на 4 MB | ESP32-S3, 4 MB flash | то же | `tbr-hub` 4 MB (MQTT, Zigbee OTA для потоковых образов) | веб-прошивальщик | выпущен |
| Хост Linux (x86_64, aarch64, armv6, armv7, mips, mipsel) | ПК, Raspberry Pi, NAS, роутер с OpenWrt, Home Assistant OS | USB-адаптер или TCP-радио: EmberZNet (EZSP 8–19, 6.7 или новее; проверены на оборудовании EZSP 9, 13 и 19), NCP zigbee-rs (ZRHP), TI Z-Stack 3.x.0 (ZNP, экспериментально) или ZiGate (JN5169, экспериментально) | `zigbee-rs-hub` (MQTT, расширенная консоль, Zigbee OTA с хранилищем образов) | статический бинарник + systemd, образ контейнера, дополнение Home Assistant (armv6: только бинарник; [docs/linux.md](linux.ru.md)) | проверено на ПК с настоящими радио: стик CC2652P, модуль ZiGate на JN5169 и NCP zigbee-rs. Мы не пробовали: Raspberry Pi, роутеры с OpenWrt (mips, mipsel — по возможности), дополнение |
| Espressif ESP32-S31-Function-CoreBoard-1 | ESP32-S31 (RISC-V), 16 MB flash, 16 MB PSRAM, гигабитный Ethernet (RGMII, YT8531) + станция Wi-Fi 6 | собственное радио 802.15.4 в S31: NCP ZRHP zigbee-rs внутри процесса (ядро 1, состояние в PSRAM), хост ZRHP хаба через канал в памяти; или донгл в порту USB-A (NCP zigbee-rs на nRF52840 по CDC-ACM, стик EmberZNet ZBT-1/CP210x с RTS/CTS) | `zrh-s31hub` (ESP-IDF v6.1.1, свой workspace) | USB (артефакт сборки CI) | **bring-up**: на одной плате NCP внутри процесса создал сеть, а роутер подключился, прошёл интервью и был удалён через API консоли; в USB-порту донгл zigbee-rs на nRF52840 вёл спящее конечное устройство, а ZBT-1 (EmberZNet 7.1.1, EZSP 9) прошёл удержание сети, сброс, подключение и интервью спящего конечного устройства и команды из очереди при его poll, сканирования, бэкап с ключами, перезапуск чипа и отключение/подключение; связь Ethernet, веб-интерфейс и API ещё не запускались ([docs/esp32-s31.md](esp32-s31.ru.md)) |
| SONOFF Dongle Max (Dongle-M) | ESP32-D0WDR2-V3, 16 MB flash, 2 MB PSRAM, Ethernet (PoE) + Wi-Fi | EFR32MG24, NCP EmberZNet от SONOFF (7.4.5 / EZSP 13 или 9.1.0 / EZSP 19) или NCP zigbee-rs (ZRHP); хаб может прошить любой из них | `zrh-donglem` (MQTT, расширенная консоль, Zigbee OTA с хранилищем образов в разделе `files` SONOFF после занятия, самообновление) | веб-прошивальщик (для этой платы свои шаги, без стирания), веб-консоль SONOFF или esptool; таблица, загрузчик и приложение SONOFF остаются | проверено с обеими прошивками радио ([docs/dongle-max.md](dongle-max.ru.md)) |
| SONOFF Zigbee Bridge Pro Gen2 (ZBBridge-PR2) | ESP32-S3, 16 MB flash, 8 MB octal PSRAM, Wi-Fi | ESP32-H2, NCP zigbee-rs / ZRHP | `zrh-pr2`; `zrh-pr2-matter` с мостом Matter (экспериментально) | USB (веб-прошивальщик), после бэкапа | проверено ([docs/sonoff-zbbridge-pr2.md](sonoff-zbbridge-pr2.ru.md), [docs/matter-bridge.md](matter-bridge.ru.md)) |
| HamGeek HMG-01 Plus, SONOFF Zigbee Bridge Pro, AVATTO GW90-TI | классический ESP32 (4 или 16 MB flash) | TI CC2652P/P7: Z-Stack 3.x.0 (ZNP) или NCP zigbee-rs (ZRHP, HMG-01 Plus) | lite-редакция: `zrh-lite`, `zrh-lite-znp`, `zrh-zbbp`, `zrh-gw90` | USB: веб-прошивальщик (установка со стиранием) для HMG-01 Plus и GW90-TI; esptool через UART-адаптер для Bridge Pro | экспериментально: HMG-01 Plus запускал `zrh-lite-znp`; есть отчёт (0.7.x): у тестировщика хаб работает на Bridge Pro и GW90-TI, без полной проверки (сбой PSRAM Bridge Pro на 0.6.0 после программного сброса исправлен в #201) ([docs/lite-edition.md](lite-edition.ru.md)) |
| eWeLink ZB-GW03 (V1.2, V1.4) | ESP32, 4 MB flash, Ethernet | EFR32MG21: EmberZNet 6.7.8 (V1.2, Gecko bootloader 1.3.x), 7.4.x или 9.1.2 (V1.4, 1.9.x) | `zrh-gw03` (lite-редакция с бэкендом EZSP) | USB (отладочные площадки) | есть отчёты (0.7.x): хаб работает у двух пользователей, у одного из них V1.4; без полной проверки ([docs/zb-gw03.md](zb-gw03.ru.md)) |
| Координатор Egony S3-MG21 (V5LAN с ESP32-S3FH4R2 Super Mini) | ESP32-S3, 4 MB flash, 2 MB quad PSRAM, Wi-Fi | EFR32MG21 (Ebyte E104): NCP EmberZNet (EZSP 8–19) с RTS/CTS на 115 200 бод | `zrh-s3-mg21` (бэкенд EZSP, MQTT, Zigbee OTA для передаваемых образов, прошивка радио через его загрузчик Gecko) | USB (CH340C несущей платы): веб-прошивальщик или esptool, для ROM-загрузчика удерживать BOOT | на оборудовании не проверен ([docs/egony-s3-mg21.md](egony-s3-mg21.ru.md)) |
| Координатор Egony S3-MG21 на V5LAN rev1.1S (без CH340C) | ESP32-S3, 4 MB flash, 2 MB quad PSRAM, Wi-Fi | как выше | `zrh-s3-mg21-usj` (`zrh-s3-mg21` с консолью на USB-Serial-JTAG S3) | USB (собственный USB-C Super Mini): веб-прошивальщик или esptool | есть отчёт: на экземпляре тестера работала равноценная сборка ([docs/egony-s3-mg21.md](egony-s3-mg21.ru.md#v5lan-rev11s-без-ch340c)) |
| SONOFF Dongle Max CC2674P10 (Dongle-MP10) | ESP32-S3R8, 16 MB flash, 8 MB octal PSRAM, Ethernet CH390 по SPI (PoE) + Wi-Fi | TI CC2674P10: Z-Stack 3.x.0 (ZNP) от SONOFF на 115 200 бод | `zrh-mp10` (бэкенд ZNP, MQTT, расширенная консоль, Zigbee OTA с хранилищем образов, прошивка радио через его ROM-загрузчик) | USB (USB-Serial-JTAG S3): веб-прошивальщик или esptool, после бэкапа | есть отчёт (0.7.x): хаб работает у пользователя, без полной проверки ([docs/sonoff-dongle-mp10.md](sonoff-dongle-mp10.ru.md)) |
| LilyGO T-ETH-Lite ESP32 | ESP32-WROVER-E, 16 MB flash, 8 MB quad PSRAM, Ethernet RTL8201 (PoE-модуль по желанию) + Wi-Fi | внешний модуль CC2652: Z-Stack 3.x.0 (ZNP) на 115 200 бод | `zrh-teth` (ZNP-образ lite-редакции с поддержкой PSRAM на 16-мегабайтной safeboot-таблице; собирается в CI, не выпущен) | USB-UART-адаптер на гребёнке (моста USB нет), esptool | на оборудовании не проверено ([docs/lilygo-t-eth.md](lilygo-t-eth.ru.md#t-eth-lite-esp32)) |
| LilyGO T-Internet-POE | ESP32-WROOM-32E, 4 MB flash, без PSRAM, Ethernet LAN8720 (PoE) + Wi-Fi | внешний модуль CC2652 (подключение LilyZig из XZG): Z-Stack 3.x.0 (ZNP) | `zrh-tipoe` (`zrh-lite-znp` на её профиле; собирается в CI, не выпущен) | USB-UART-адаптер на разъёме прошивки, esptool | на оборудовании не проверено ([docs/lilygo-t-eth.md](lilygo-t-eth.ru.md#t-internet-poe)) |
| LilyGO T-POE-Pro, T-Internet-COM | ESP32-WROVER(-E), 16 MB flash, 8 MB quad PSRAM, Ethernet LAN8720 (такт с GPIO0; PoE у T-POE-Pro) + Wi-Fi | внешний модуль CC2652 на линиях TFT / TF | пока нет (только файлы плат) | | не проверено ([docs/lilygo-t-eth.md](lilygo-t-eth.ru.md#t-poe-pro)) |
| LilyGO T-ETH-Lite ESP32-S3, T-ETH-ELite | ESP32-S3-WROOM-1, 16 MB flash, 8 MB octal PSRAM, Ethernet W5500 (PoE) | внешний модуль CC2652 | нет (драйвера W5500 пока нет; только файлы плат) | | не проверено ([docs/lilygo-t-eth.md](lilygo-t-eth.ru.md#t-eth-lite-esp32-s3)) |

**Радио EmberZNet (EZSP).** Каждый хост EZSP (Linux, Dongle Max, ZB-GW03,
USB-порт S31, `hubctl`) принимает EmberZNet 6.7 или новее, EZSP от 8 до 19.
EZSP 9 (EmberZNet 7.1.1), 13 (7.4.5) и 19 (9.1.0) проверены на оборудовании,
18 (9.0.2) работает у пользователя на ZB-GW03; остальное поддержано по
исходникам SDK и на симуляторе. Сеть,
сохранённая на стике, которой не владеют записи хаба, **удерживается**:
остаётся вне эфира, пока вы не решите (**Settings › Network**: *Adopt
network* с вводом `ADOPT` или новая сеть; `network/adopt`, `network/reset`).
Команды, поставленные в очередь для спящего устройства, уходят при его
следующем poll, если оно опрашивает родителя не реже примерно раза в 31 с;
устройства, опрашивающие реже, получают их после своего следующего отчёта
([docs/ezsp-backend.md](ezsp-backend.ru.md)).

## Удалённое радио
<!-- source: #remote-radio sha256:67c04c81f11e -->

Обе платы могут работать и на **удалённом радио**: Zigbee-радио за мостом
serial-over-TCP в локальной сети (ESPHome `stream_server`, XZG/ZigStar,
Tasmota; как `tcp://host:6638` у Zigbee2MQTT), например радио старого шлюза
на ESP32, которому хаб не по размеру
([docs/remote-radio.md](remote-radio.ru.md); **Settings › Zigbee
radio**; радио ZRHP на обеих платах, EmberZNet (EZSP) на Dongle Max; лучше
Ethernet, мосты — открытый TCP без аутентификации).

## Варианты образов и память
<!-- source: #image-variants-and-memory sha256:8c6ab98d3afe -->

Требования к оборудованию и бэкендам, матрица возможностей и готовности:
[Firmware profiles and coordinator backends](coordinator-profiles.ru.md);
что на каком образе запускалось, доверие к его updater и пути назад:
[Compatibility and recovery](compatibility.md). Переезд с Zigbee2MQTT
или ZHA без повторного подключения устройств:
[Переход с Zigbee2MQTT или ZHA](migration.ru.md). Устройства, которые
подключаются по install code (или его QR-коду):
[Install code](install-codes.ru.md) (с радио zigbee-rs — начиная с NCP 0.1.8).

Образы S3 используют разметки safeboot ([docs/safeboot.md](safeboot.ru.md)).
Обычные сборки — фичи `mqtt-lite,log-warn,ota` без удалённого радио (4 МБ) и
`mqtt,advanced,ota-store,json-migration,catalog-fetch` (8 МБ): в обеих есть
обычные устройства ZCL, Tuya и Green Power, группы/сцены/привязки, локальные
автоматизации, каталог, WebSocket/HA и MQTT-мост (на 4 МБ — собственный
клиент, на 8 МБ — esp-mqtt из ESP-IDF), OTA-сервер Zigbee для устройств в
обеих, а на 8 МБ ещё и чтение JSON-записей устройств 0.4.x и собственная
загрузка каталога. Ручная ZCL/Tuya-консоль и просмотр живых кадров вынесены в
необязательную фичу `advanced`; образ без неё отвечает на соответствующие
запросы API `unsupported`. Есть ли они, сообщает `hub/info.advanced`.
OTA-сервер Zigbee для устройств (`ota`; `ota-store` добавляет хранилище
образов в `hubdata` разметки 8 МБ и включает `ota`) есть в каждом образе: в
образах 4 МБ — для потоковых образов (файл отдаёт вкладка Updates или Home
Assistant), а чтобы он поместился, в них нет чтения JSON-записей устройств
0.4.x (чтобы сохранить устройства платы с 0.4.x через
`tools/flow/s3_relayout.py`, сначала запустите приложение 0.5.0).
Расширения здоровья сети (`health-extras`: счётчики и таблицы NCP,
сканирования энергии и лёгкое сканирование, часы устройства) есть в каждом
образе, кроме образов S3 на 4 МБ, чья вкладка Health показывает связи
устройств и оценку ([docs/network-health.md](network-health.ru.md)).

```sh
RUSTUP_TOOLCHAIN=esp tools/build-hub-firmware.sh --layout 4mb --locked
# Только Octal или расширенная сборка для 4 МБ:
RUSTUP_TOOLCHAIN=esp tools/build-hub-firmware.sh --layout 4mb --psram octal --locked
RUSTUP_TOOLCHAIN=esp tools/build-hub-firmware.sh --layout 4mb --locked -- --features advanced
```

Каждый образ помечает в бинарнике свои фичи и режим PSRAM;
`tools/release-images.py` отклоняет образ, метка которого не совпадает с
описанием платы (например, сборку 8 МБ, оставшуюся в каталоге 4 МБ).

Quad/Octal — интерфейс установленной PSRAM, а не её объём; для 2, 4, 8 и
16 МБ PSRAM пределы одинаковы: семь HTTP-сокетов, 128 КиБ в очереди на
WebSocket-клиента (384 КиБ всего). Снимок подписки уходит фрагментами
одного WebSocket-сообщения, каждый создаётся после отправки предыдущих, так
что большой непрерывный буфер не нужен. `hub/system` сообщает
`memory_mode`, `build` образа (фичи, режим PSRAM) и эти `limits`.

Каждый образ определяет PSRAM при старте. Без неё (образ собран под другой
интерфейс или у модуля её нет) приложение **не запускается**: на
лабораторной плате N4R8 Quad-образ оставлял ~35 КБ внутренней кучи и падал,
как только подключались клиенты, — данные приложения и буферы Wi-Fi/lwIP
иначе лежат в PSRAM. Ядро хаба сохраняет сеть Zigbee (сессия NCP, хранилище
хоста); веб-страница, `/api` (HTTP 503, `psram_missing`) и `info` в консоли
говорят, какой образ прошить. Классические шлюзы на ESP32 без PSRAM (SMLIGHT
SLZB-06, не проверен) получают образы, собранные без поддержки PSRAM, чьё
приложение работает из внутренней RAM в экспериментальном профиле без PSRAM
(`docs/no-psram.md`: пределы, измерения, чего не хватает). Шлюзы только с
4 МБ flash и без PSRAM (HamGeek HMG-01 Plus, экспериментально: первый
экземпляр запускал `zrh-lite-znp`) получают **lite-редакцию** (`zrh-lite` на
NCP zigbee-rs, `zrh-lite-znp` на Z-Stack от TI; `docs/lite-edition.md`):
один бэкенд, без MQTT и TLS, Ethernet или Wi-Fi по одному за раз,
собственные пределы, обновления через updater S3, собранный для
классического ESP32 (разметка safeboot). SONOFF Zigbee Bridge Pro (4 МБ flash,
2 МБ PSRAM, только Wi-Fi; есть отчёт: у тестировщика работает 0.7.x,
сбой PSRAM на 0.6.0 исправлен в #201)
получает ZNP-образ lite-редакции, собранный с поддержкой PSRAM, `zrh-zbbp`, с
пределами профиля с PSRAM (`docs/zbbridge-pro.md`). AVATTO GW90-TI (16 МБ
flash, Ethernet с PoE, CC2652P, встроенная PSRAM непригодна; есть отчёт о работе 0.7.x)
получает ZNP-образ lite-редакции на таблице safeboot 16 МБ, `zrh-gw90`, со
слотами банков полного каталога и хранилищем OTA-образов Zigbee в своих
8 МиБ `hubdata` (`docs/avatto-gw90.md`). eWeLink ZB-GW03 (EACHEN ZbBridge Pro
Ethernet: 4 МБ flash, без PSRAM, LAN8720, EFR32MG21 с EmberZNet 6.7.8 на V1.2,
7.4.5 или 9.1.2 на V1.4; есть отчёты о работе 0.7.x) получает EZSP-образ lite-редакции,
`zrh-gw03`, только с бэкендом EZSP (`docs/zb-gw03.md`). Координатор Egony
S3-MG21 (ESP32-S3FH4R2 Super Mini с 4 МБ flash и 2 МБ quad PSRAM на несущей
плате Egony V5LAN, только Wi-Fi, EFR32MG21 с NCP EmberZNet; не проверен)
получает `zrh-s3-mg21` — прошивку шлюза только с бэкендом EZSP на таблице
safeboot 4 МБ для S3, с MQTT и Zigbee OTA (`docs/egony-s3-mg21.md`). SONOFF
Dongle Max CC2674P10 (Dongle-MP10: ESP32-S3R8 с 16 МБ flash и 8 МБ octal PSRAM,
CC2674P10 с координатором Z-Stack от SONOFF, Ethernet CH390 по SPI с PoE; есть
отчёт о работе 0.7.x) получает `zrh-mp10` — прошивку шлюза с бэкендом ZNP и CH390 на таблице
safeboot 16 МБ для S3, с возможностями полной редакции (`docs/sonoff-dongle-mp10.md`). LilyGO
T-ETH-Lite ESP32 (ESP32-WROVER-E с 16 МБ flash и 8 МБ PSRAM, Ethernet RTL8201,
внешний модуль CC2652 на гребёнках; не проверена) получает `zrh-teth` — ZNP-образ
`zrh-gw90`, собранный с поддержкой PSRAM, а LilyGO T-Internet-POE (4 МБ, без
PSRAM, LAN8720) — `zrh-tipoe`, `zrh-lite-znp` на её профиле; оба пока только из
CI, до выпуска. Остальные платы серии LilyGO T-ETH пока имеют только файлы плат
без образа (`docs/lilygo-t-eth.md`). SONOFF Zigbee Bridge
Pro Gen2 (ZBBridge-PR2: ESP32-S3 с 16 МБ flash и 8 МБ octal PSRAM, ESP32-H2,
только Wi-Fi) получает `tbr-hub`, собранный под его пины,
`zrh-pr2`, на той же таблице 16 МБ, с NCP zigbee-rs на H2
(`docs/sonoff-zbbridge-pr2.md`); и, по желанию, `zrh-pr2-matter` — то же с
мостом Matter (экспериментально, тестовые сертификаты Matter: Home Assistant
нужен параметр test-net DCL его Matter Server; собственный канал обновлений;
`docs/matter-bridge.md`).
