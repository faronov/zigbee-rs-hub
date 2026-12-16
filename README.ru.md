[English](README.md) | **Русский**
<!-- source: README.md sha256:88c9e1dd04c3 -->

# zigbee-rs-hub

Самостоятельный Zigbee-хаб на Rust для платы **Espressif Thread Border Router /
Zigbee Gateway** (хост ESP32-S3 + радио ESP32-H2). На H2 работает NCP
[zigbee-rs](https://github.com/faronov/zigbee-rs), на S3 — хаб, который
общается с ним по **ZRHP v1** (протокол хоста zigbee-rs, спецификация:
`docs/book/src/advanced/host-protocol.md` в zigbee-rs) через UART платы.

ZRHP остаётся протоколом для USB/UART (сетевого транспорта нет). Внешний
интерфейс самого хаба — WebSocket JSON API.

То же приложение хаба работает и на **SONOFF Dongle Max** (классический
ESP32 + EFR32MG24 со стоковым NCP EmberZNet от SONOFF) через бэкенд EZSP
([docs/dongle-max.md](docs/dongle-max.ru.md)), и **на Linux**
(`zigbee-rs-hub`: демон с USB- или TCP-радио, образ контейнера и дополнение
Home Assistant, начиная с хаба 0.5.0; [docs/linux.md](docs/linux.ru.md)).

Обе платы могут работать и на **удалённом радио**: Zigbee-радио за мостом
serial-over-TCP в локальной сети (ESPHome `stream_server`, XZG/ZigStar,
Tasmota; как `tcp://host:6638` у Zigbee2MQTT), например радио старого шлюза
на ESP32, которому хаб не по размеру
([docs/remote-radio.md](docs/remote-radio.ru.md); **Settings › Zigbee
radio**; радио ZRHP на обеих платах, EmberZNet (EZSP) на Dongle Max; лучше
Ethernet, мосты — открытый TCP без аутентификации).

## Снимки экрана

Веб-интерфейс на симулированном хабе, снимки пересобирает
`tools/screenshots.py` (демон Linux с `--radio sim`, демонстрационные имена,
вымышленные параметры сети; карточка Firmware и страница настройки получают
ответы хаба на ESP32-S3 от скрипта, потому что у демона Linux их нет).

| | |
|---|---|
| [![Devices](docs/images/ui/devices.png)](docs/images/ui/devices.png) **Devices**: сеть и сущности каждого устройства | [![Устройство](docs/images/ui/device.png)](docs/images/ui/device.png) **Устройство**: управление, настройка и диагностика |
| [![Карта сети](docs/images/ui/map.png)](docs/images/ui/map.png) **Map**: кто кого слышит, LQI каждой связи ([docs/network-map.md](docs/network-map.ru.md)) | [![Здоровье сети](docs/images/ui/health.png)](docs/images/ui/health.png) **Health**: оценка, связи, счётчики радио, энергия каналов ([docs/network-health.md](docs/network-health.ru.md)) |
| [![Обновление прошивки](docs/images/ui/firmware.png)](docs/images/ui/firmware.png) **Settings › Firmware**: обновление хаба ([Обновление хаба](#обновление-хаба-и-его-радио)) | [![Страница настройки](docs/images/ui/setup.png)](docs/images/ui/setup.png) **Страница настройки**: Wi-Fi через открытую сеть настройки ([Настройка без сети](#настройка-без-сети)) |

## Оборудование

| Оборудование | Хост | Радио / бэкенд | Образ | Установка | Состояние |
|---|---|---|---|---|---|
| Плата Espressif Thread BR / Zigbee Gateway, S3 на 8 MB | ESP32-S3, PSRAM quad или octal | ESP32-H2, NCP zigbee-rs / ZRHP | `tbr-hub` 8 MB (MQTT, расширенная консоль, Zigbee OTA с хранилищем образов) | веб-прошивальщик | выпущен |
| та же плата, образец S3 на 4 MB | ESP32-S3, 4 MB flash | то же | `tbr-hub` 4 MB (MQTT, Zigbee OTA для потоковых образов) | веб-прошивальщик | выпущен |
| Хост Linux (x86_64, aarch64, armv7, mips, mipsel) | ПК, Raspberry Pi, NAS, роутер с OpenWrt, Home Assistant OS | USB-адаптер или TCP-радио: EmberZNet (EZSP 8–18, 6.7 или новее; проверены на оборудовании EZSP 9 и 13), NCP zigbee-rs (ZRHP) или TI Z-Stack 3.x.0 (ZNP, экспериментально) | `zigbee-rs-hub` (MQTT, расширенная консоль, Zigbee OTA с хранилищем образов) | статический бинарник + systemd, образ контейнера, дополнение Home Assistant ([docs/linux.md](docs/linux.ru.md)) | новое в хабе 0.5.0 (mips, mipsel — по возможности); проверено на симулированных радио (CI, сквозные тесты интеграции) |
| Espressif ESP32-S31-Function-CoreBoard-1 | ESP32-S31 (RISC-V), 16 MB flash, 16 MB PSRAM, гигабитный Ethernet (RGMII, YT8531) + станция Wi-Fi 6 | собственное радио 802.15.4 в S31: NCP ZRHP zigbee-rs внутри процесса (ядро 1, состояние в PSRAM), хост ZRHP хаба через канал в памяти; или донгл в порту USB-A (NCP zigbee-rs на nRF52840 по CDC-ACM, стик EmberZNet ZBT-1/CP210x с RTS/CTS) | `zrh-s31hub` (ESP-IDF v6.1.1, свой workspace) | USB (артефакт сборки CI) | **bring-up**: на одной плате NCP внутри процесса создал сеть, а роутер подключился, прошёл интервью и был удалён через API консоли; в USB-порту донгл zigbee-rs на nRF52840 вёл спящее конечное устройство, а ZBT-1 (EmberZNet 7.1.1, EZSP 9) прошёл удержание сети, сброс, подключение и интервью спящего конечного устройства и команды из очереди при его poll, сканирования, бэкап с ключами, перезапуск чипа и отключение/подключение; связь Ethernet, веб-интерфейс и API ещё не запускались ([docs/esp32-s31.md](docs/esp32-s31.ru.md)) |
| SONOFF Dongle Max (Dongle-M) | ESP32-D0WDR2-V3, 16 MB flash, 2 MB PSRAM, Ethernet (PoE) + Wi-Fi | EFR32MG24, NCP EmberZNet 7.4.5 от SONOFF / EZSP 13 или NCP zigbee-rs (ZRHP), который может прошить хаб | `zrh-donglem` (MQTT, расширенная консоль, Zigbee OTA с хранилищем образов в разделе `files` SONOFF после занятия, самообновление) | веб-консоль SONOFF (в `ota_1`; таблица, загрузчик и приложение SONOFF остаются) или USB | работает на одном лабораторном экземпляре (сессия EZSP за 2,6 с, спящее конечное устройство подключено и прошло интервью); чек-лист HIL — в `docs/dongle-max.md` |
| SONOFF Zigbee Bridge Pro Gen2 (ZBBridge-PR2) | ESP32-S3, 16 MB flash, 8 MB octal PSRAM, Wi-Fi | ESP32-H2, NCP zigbee-rs / ZRHP | `zrh-pr2`; `zrh-pr2-matter` с мостом Matter (экспериментально) | USB (веб-прошивальщик), после бэкапа | проверено в поле на одном лабораторном экземпляре ([docs/sonoff-zbbridge-pr2.md](docs/sonoff-zbbridge-pr2.ru.md), [docs/matter-bridge.md](docs/matter-bridge.ru.md)) |
| HamGeek HMG-01 Plus, SONOFF Zigbee Bridge Pro, AVATTO GW90-TI | классический ESP32 (4 или 16 MB flash) | TI CC2652P/P7: Z-Stack 3.x.0 (ZNP) или NCP zigbee-rs (ZRHP, HMG-01 Plus) | lite-редакция: `zrh-lite`, `zrh-lite-znp`, `zrh-zbbp`, `zrh-gw90` | USB: веб-прошивальщик (установка со стиранием) для HMG-01 Plus и GW90-TI; esptool через UART-адаптер для Bridge Pro | экспериментально: HMG-01 Plus запускал `zrh-lite-znp`, Bridge Pro — `zrh-zbbp` 0.6.0 до сбоя PSRAM после программного сброса (исправлен в #201); GW90-TI не проверен ([docs/lite-edition.md](docs/lite-edition.ru.md)) |
| eWeLink ZB-GW03 (V1.2, V1.4) | ESP32, 4 MB flash, Ethernet | EFR32MG21: EmberZNet 6.7.8 (V1.2, Gecko bootloader 1.3.x) или 7.4.x (V1.4, 1.9.x) | `zrh-gw03` (lite-редакция с бэкендом EZSP) | USB (отладочные площадки) | на оборудовании не проверен ([docs/zb-gw03.md](docs/zb-gw03.ru.md)) |
| Координатор Egony S3-MG21 (V5LAN с ESP32-S3FH4R2 Super Mini) | ESP32-S3, 4 MB flash, 2 MB quad PSRAM, Wi-Fi | EFR32MG21 (Ebyte E104): NCP EmberZNet (EZSP 8–18) с RTS/CTS на 115 200 бод | `zrh-s3-mg21` (бэкенд EZSP, MQTT, Zigbee OTA для передаваемых образов, прошивка радио через его загрузчик Gecko) | USB (CH340C несущей платы): веб-прошивальщик или esptool, для ROM-загрузчика удерживать BOOT | на оборудовании не проверен ([docs/egony-s3-mg21.md](docs/egony-s3-mg21.ru.md)) |

**Радио EmberZNet (EZSP).** Каждый хост EZSP (Linux, Dongle Max, ZB-GW03,
USB-порт S31, `hubctl`) принимает EmberZNet 6.7 или новее, EZSP от 8 до 18;
EZSP 9 (EmberZNet 7.1.1) и 13 (EmberZNet 7.4.5) проверены на оборудовании,
остальное поддержано по исходникам SDK и на симуляторе. Сеть,
сохранённая на стике, которой не владеют записи хаба, **удерживается**:
остаётся вне эфира, пока вы не решите (**Settings › Network**: *Adopt
network* с вводом `ADOPT` или новая сеть; `network/adopt`, `network/reset`).
Команды, поставленные в очередь для спящего устройства, уходят при его
следующем poll, если оно опрашивает родителя не реже примерно раза в 31 с;
устройства, опрашивающие реже, получают их после своего следующего отчёта
([docs/ezsp-backend.md](docs/ezsp-backend.ru.md)).

## Этапы

| Этап | Содержание | Статус |
|---|---|---|
| **0** | Прошивка S3 `tbr-bridge`: мост USB ↔ UART H2 с автосбросом esptool, чтобы H2 можно было прошивать и опрашивать с компьютера; бэкапы флеша обоих чипов | **готово**: на плате мост 0.2.2; esptool через автосброс, проверенные бэкапы обоих чипов, обмен spinel; перепрошивка S3 через hwlab без кнопок; RTS/CTS на резервных линиях, замерено до 2 Мбод (см. «Статус») |
| **1** | ZRHP-хост на S3 на `zigbee-zrhp` (`std`): сессия, ARQ, кредиты, восстановление; жизненный цикл NCP на H2: определение размера флеша, обновление `FW_*` в неактивный слот H2 с пробной загрузкой, подтверждением и **откатом на стороне H2** (A/B-слоты; S3 не хранит образы NCP); восстановление через ROM-загрузчик H2 — только ручной путь с образом от оператора | **в работе** (ветка `phase1`): ядро хоста `hub-ncp` проверено на симулированном NCP, `hubctl` на macOS, прошивка `tbr-hub` (режим хаба + мост как режим по умолчанию); на железе: сбросы и восстановление, длительный прогон, обновление `FW_*` с откатом и подтверждением, `tbr-hub` на S3 (см. «Статус этапа 1») |
| **2** | Самостоятельный хаб: таблицы на стороне хоста (подкачка, журнал хранилища хоста), WebSocket JSON API, Wi-Fi и Ethernet W5500, PTA-сосуществование включается автоматически при работающем Wi-Fi | **в работе** (ветка `stage2`): движок на ядре хоста, реестр устройств в `hubdata`, WebSocket JSON API на компьютере (`hubctl serve`) и на S3 через Wi-Fi, проверка каталога, разметки 8 МБ (продукт) / 4 МБ (разработка); сборка приложения для S3 — 2,1 МиБ, см. «Этап 2» |

## Релизы и веб-прошивальщик

Прошивки для платы берутся из GitHub-релизов с тегами (`hub-v*` в этом
репозитории для S3, `ncp-v*` в zigbee-rs для H2) и ставятся из браузера:
**<https://faronov.github.io/zigbee-rs/flasher/>** (Chrome или Edge на
компьютере, Web Serial, [ESP Web Tools](https://esphome.github.io/esp-web-tools/);
подробности в книге zigbee-rs, глава «Web Flasher»).

| Пункт в прошивальщике | Порт | Образ |
|---|---|---|
| Thread Border Router board, S3 (4 MB / 8 MB, определяется) | S3, USB2 | `tbr-hub` на разметке safeboot своего размера flash: updater в `factory`, хаб в своём слоте приложения ([docs/safeboot.md](docs/safeboot.ru.md)) |
| Thread Border Router board, H2 | H2, USB1 | ZRHP NCP, UART 921 600 с RTS/CTS |

- **Размер флеша:** для S3 прошивальщик сначала читает ID флеша и таблицу
  разделов (*Connect and read the flash size*) и выбирает самый большой
  подходящий образ; образ для 8 MB на чип с 4 MB не предлагается (он бы не
  загрузился). Если на чипе другая таблица разделов (например, 4 MB dev →
  8 MB), стирание обязательно: сначала сделайте бэкап сети (веб-интерфейс или
  `network/backup`).
- **Обновление (по умолчанию)** пишет загрузчик, таблицу разделов, пустой
  `otadata` (8 MB) и приложение; `nvs` (Wi-Fi, режим загрузки, токен API) и
  `hubdata` (реестр устройств, хранилище ZRHP-хоста) остаются. В диалоге
  ESP Web Tools галочку *Erase device* не ставьте.
- **Стирание** (галочка на странице) — для первой установки поверх прошивки
  Espressif или tbr-bridge со стандартной разметкой, либо чтобы сбросить хаб.
  H2 и его сеть не затрагиваются.
- Пока работает tbr-hub или tbr-bridge, на USB2 видны два порта моста, а не
  USB-Serial-JTAG самого S3: сначала переключите его кнопкой на странице
  (касание 1200 бод на втором, консольном порту) или командой консоли
  `s3 usj`. После установки S3 стартует в режиме моста; `mode hub` и
  `wifi set <ssid> <password>` в консоли делают из него хаб. Консоль в
  браузере <https://faronov.github.io/zigbee-rs/flasher/console/> делает это
  через форму (*Set up Wi-Fi*: Wi-Fi, режим хаба, адрес и токен API в виде
  ссылки на веб-интерфейс) и служит терминалом для второго (консольного)
  порта.
- Образы для 8 MB ещё не запускались на плате с 8 MB (пока только образец
  на 4 MB).

### Настройка без сети

Если через 30 с после загрузки (2 мин при сохранённых учётных данных Wi-Fi)
ни у одного интерфейса нет адреса, хаб открывает **открытую точку доступа
настройки** `zrh-<плата>-XXXX` (XXXX из MAC). Подключитесь к ней с
телефона: телефон предложит **войти в сеть** и сам откроет страницу
настройки (captive portal: пока точка доступа работает, любое DNS-имя —
её адрес, а проверки связи телефонов — `generate_204` Android,
`hotspot-detect.html` Apple, `connecttest.txt` Windows, Firefox —
получают страницу), или откройте `http://192.168.71.1/` вручную (адрес
печатают консольная команда `setup` и лог): страница показывает сети поблизости, принимает
учётные данные Wi-Fi, на платах с Ethernet предлагает **Ethernet only**
(без станции и без точки доступа; `setup on` в консоли отменяет) и
Точка доступа **открыта**: любой рядом может подключиться и прочитать
всё, что через неё идёт, включая пароль Wi-Fi, введённый на странице, —
как у любой открытой точки настройки; настраивайте рядом с хабом и
быстро. Поэтому сама страница ничего не меняет: изменение (учётные данные
Wi-Fi или Ethernet only) уходит вместе с запросом страницы и до 2 минут
ждёт **подтверждения на хабе** — **кнопку удерживать 3–10 с** (на S3 —
BOOT; короткое нажатие всегда остаётся permit join) или `setup confirm` в
USB-консоли (`setup` показывает ждущее изменение). Страница говорит,
что делать: какую кнопку, что делает светодиод (часто мигает, когда
кнопку держат достаточно долго, — тогда отпустить; горит секунду, когда
хаб принял изменение) и сколько осталось времени. Подтверждение
применяет именно это изменение: следом не идёт никакой запрос, и
перехватить нечего; удержание засчитывается только изменению, которое
уже ждало, когда кнопку нажали (запрошенное во время удержания
аннулируется). Любой другой запрос за это время (другое устройство,
другое изменение или сессия страницы с другого устройства: адрес и MAC с
аренды DHCP) аннулирует ждущее изменение до конца этих 2 минут, и
страница об этом сообщает; она же предупреждает, если ждёт изменение
другого устройства. **API-токен через точку доступа не передаётся**: `token` в
USB-консоли или веб-интерфейс в локальной сети кнопкой хаба (ниже).
Когда у хаба появился адрес, страница показывает его —
`http://<адрес>/` с кнопкой копирования — и **имя `.local`**
`http://zrh-<плата>-xxxx.local/` (multicast DNS; роутеры видят то же
имя из DHCP) и не убирает их, когда точка доступа пропала; консоль их
тоже печатает. Точка доступа закрывается через две минуты после адреса
по Wi-Fi со страницы (через минуту — при любом другом интерфейсе). Сканирование сетей — не
чаще раза в 30 с и не во время подключения станции. Веб-интерфейс и
WebSocket API отклоняют запросы через точку доступа. Без PSRAM (lite) —
только пока у Ethernet нет адреса, на драйвере резервного Wi-Fi и с его
проверкой памяти; у Ethernet-only образа SLZB-06 её нет.

**API-токен без консоли (кнопка связи).** Окно ввода токена в
веб-интерфейсе в локальной сети предлагает **Get the token with the
hub's button**: страница просит хаб (`hub/link/start` до `auth`, API
1.12), и хаб отвечает ей токеном, когда в течение минуты кто-то у хаба
удержит кнопку 3–10 с (на S3 — BOOT; `link confirm` в USB-консоли — то
же). Физическое присутствие вместо консоли, как кнопка связи моста Hue:
ждёт один запрос, одно удержание отвечает на него; второй клиент за это
время аннулирует оба на минуту (чужой в сети может только отменить, но не
получить токен, ради которого владелец держит кнопку), запрос во время
удержания аннулируется, а если одновременно ждёт изменение со страницы
настройки — удержание не отвечает ни на одно. Через точку доступа
настройки — никогда: её клиенты до API не достают. И просить может только
клиент из подсети самого хаба, что бы он ни прислал; а так как WebSocket
не подчиняется CORS, браузер там — только со страницы самого хаба
(`Origin` — адрес хаба или `zrh-<плата>-xxxx.local`), а не со страницы
другого сайта или с имени, перепривязанного на адрес хаба. Клиент из
другой подсети или VLAN (Home Assistant или браузер) берёт токен в
консоли или в веб-интерфейсе.

**Improv Serial.** Образы шлюзов (lite, Dongle Max) отвечают Improv Serial
на консольном порту: сразу после установки по USB веб-прошивальщик
предлагает *Connect to Wi-Fi*.

**Как выпустить релиз:** выставить версию в `firmware/hub/Cargo.toml` и
`CONFIG_APP_PROJECT_VER` (`firmware/hub/sdkconfig.defaults`) и ту же версию
в `firmware/donglem` (`zrh-donglem`: образы хаба одного релиза имеют его
версию), обновить `Cargo.lock` (`cargo update -p tbr-hub -p zrh-donglem`),
добавить раздел релиза в [CHANGELOG.md](CHANGELOG.md), закоммитить, затем
`git tag hub-vX.Y.Z && git push origin hub-vX.Y.Z`. `hub-release.yml`
проверяет версии (и те, что в собранных приложениях) и раздел журнала
изменений, собирает закреплёнными версиями инструментов и прикладывает для
каждой разметки полный образ флеша (`…-merged.bin`, смещение 0, дополнен до
размера флеша), загрузчик, таблицу разделов, пустой `otadata` (8 MB),
приложение, тот же набор для **редакции для разработчиков** 8 МБ
(`…-8mb-devtools[-opi]-…`, фича tbr-hub `dev`: инструменты разработчика
веб-интерфейса всегда включены; собирается, когда у `firmware/hub` есть эта
фича, отдельный пункт в веб-прошивальщике), а также приложение
`tbr-bridge`; для SONOFF Dongle Max
(экспериментально) — приложение для `ota_1` (`zrh-donglem-X.Y.Z-app.bin`,
он же файл для веб-консоли SONOFF; `zrh-donglem-X.Y.Z-devtools-app.bin` —
для редакции для разработчиков) и сектор `otadata`, который его выбирает
(`zrh-donglem-X.Y.Z-otadata-ota1.bin`, по 0x5D000); `release-manifest.json`
(подписан; называет `release-manifest-full.json`, где описан каждый файл)
и `SHA256SUMS`. Описание релиза — раздел журнала изменений, затем команды
esptool. Обе разметки содержат MQTT; образы 8 МБ также включают расширенную
консоль и хранилище образов Zigbee OTA (`features` у каждой платы в
манифесте; `tools/build-hub-firmware.sh`). Суффикс (`hub-v0.2.0-rc.1`)
делает пре-релиз. Переменная репозитория `HUB_RELEASE_DONGLEM=false`
исключает файлы Dongle Max. Pull request, затрагивающий файлы релиза, или
`gh workflow run hub-release.yml --ref <ветка>` запускают тот же workflow
вхолостую (ничего не публикуется; `dist/` и описание — артефакт
`hub-release`). Прошивальщик подхватывает релиз в течение шести часов, или
сразу, если в этом репозитории есть секрет `FLASHER_DISPATCH_TOKEN`
(fine-grained token, *Contents: read and write* на faronov/zigbee-rs).
Dongle Max он показывает без кнопки установки (`"web_install": false`:
стирание ESP Web Tools уничтожило бы прошивку SONOFF). **Ставить тег только
когда живой прошивальщик это умеет**: `revision` в
<https://faronov.github.io/zigbee-rs/flasher/sensor/status.json> должна
включать faronov/zigbee-rs#15 (деплой CI master, 10–20 мин после слияния);
запуск по тегу с Dongle Max проверяет `flasher_site.py` этой ревизии и
живую страницу и иначе падает.

### Варианты образов и память (после релиза 0.2.0)

Требования к оборудованию и бэкендам, матрица возможностей и готовности:
[Firmware profiles and coordinator backends](docs/coordinator-profiles.ru.md);
что на каком образе запускалось, доверие к его updater и пути назад:
[Compatibility and recovery](docs/compatibility.md). Переезд с Zigbee2MQTT
или ZHA без повторного подключения устройств:
[Переход с Zigbee2MQTT или ZHA](docs/migration.ru.md). Устройства, которые
подключаются по install code (или его QR-коду):
[Install code](docs/install-codes.ru.md) (бэкенды EZSP и ZNP).

Образы S3 используют разметки safeboot ([docs/safeboot.md](docs/safeboot.ru.md)).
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
устройств и оценку ([docs/network-health.md](docs/network-health.ru.md)).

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
2 МБ PSRAM, только Wi-Fi; не проверен: экземпляр одного тестировщика
запускал 0.6.0 до сбоя PSRAM, исправленного в #201)
получает ZNP-образ lite-редакции, собранный с поддержкой PSRAM, `zrh-zbbp`, с
пределами профиля с PSRAM (`docs/zbbridge-pro.md`). AVATTO GW90-TI (16 МБ
flash, Ethernet с PoE, CC2652P, встроенная PSRAM непригодна; не проверен)
получает ZNP-образ lite-редакции на таблице safeboot 16 МБ, `zrh-gw90`, со
слотами банков полного каталога и хранилищем OTA-образов Zigbee в своих
8 МиБ `hubdata` (`docs/avatto-gw90.md`). eWeLink ZB-GW03 (EACHEN ZbBridge Pro
Ethernet: 4 МБ flash, без PSRAM, LAN8720, EFR32MG21 с EmberZNet 6.7.8 на V1.2
или 7.4.5 на V1.4; не проверен) получает EZSP-образ lite-редакции,
`zrh-gw03`, только с бэкендом EZSP (`docs/zb-gw03.md`). Координатор Egony
S3-MG21 (ESP32-S3FH4R2 Super Mini с 4 МБ flash и 2 МБ quad PSRAM на несущей
плате Egony V5LAN, только Wi-Fi, EFR32MG21 с NCP EmberZNet; не проверен)
получает `zrh-s3-mg21` — прошивку шлюза только с бэкендом EZSP на таблице
safeboot 4 МБ для S3, с MQTT и Zigbee OTA (`docs/egony-s3-mg21.md`). SONOFF Zigbee Bridge
Pro Gen2 (ZBBridge-PR2: ESP32-S3 с 16 МБ flash и 8 МБ octal PSRAM, ESP32-H2,
только Wi-Fi; экспериментально) получает `tbr-hub`, собранный под его пины,
`zrh-pr2`, на той же таблице 16 МБ, с NCP zigbee-rs на H2
(`docs/sonoff-zbbridge-pr2.md`); и, по желанию, `zrh-pr2-matter` — то же с
мостом Matter (экспериментально, тестовые сертификаты Matter: Home Assistant
нужен параметр test-net DCL его Matter Server; собственный канал обновлений;
`docs/matter-bridge.md`).

Релиз **0.2.0** старше этих вариантов: в его образах 4 МБ нет MQTT, а
консоль включена.

### Бэкенды координатора (cargo features)

Приложение работает на бэкенде координатора, выбранном при сборке
(`docs/coordinator-boundary.md` §6, `docs/ezsp-backend.md`,
`docs/znp-backend.md`):

| Сборка | Features бэкенда | Примечания |
|---|---|---|
| `tbr-hub` (плата Thread BR) | `zrhp` (по умолчанию, обязательна: H2 говорит на ZRHP; в образе не помечается), `remote-radio` (по умолчанию: удалённое радио по TCP, `docs/remote-radio.md`; не помечается), необязательная `ezsp` (EZSP на удалённом радио; помечается; ни в одном образе: не помещается в слоты) | NCP на H2 или удалённое радио по TCP (ZRHP; EZSP с `ezsp`); `app`, `mqtt`, `advanced`, `ota`, `ota-store`, `ezsp` помечаются в образе |
| `hub-app` | `zrhp` (по умолчанию), `ezsp`, `znp`, любые вместе или ни одной; `remote-radio` (по умолчанию) | `App::start_backend(Backend::zrhp(hub) / Backend::ezsp(…) / Backend::znp(…))`, `.remote(link)` на удалённом радио (`remote-radio`); `App::start`/`start_with` требуют `zrhp` |
| `hub-mqtt`, `hub-ota` | нет | не линкуют hub-ncp и zigbee-zrhp (CI проверяет дерево) |
| `zigbee-rs-hub` (Linux) | `zrhp` + `ezsp` + `znp` + `remote-radio` (hub-app `advanced`, `ota-store`) | выбирается при старте: `--backend auto` опрашивает радио (EZSP, ZRHP, Z-Stack) на последовательном порту или удалённом радио; `--probe` печатает, что ответило (JSON), и завершается (`docs/linux.md`) |
| `hubctl` | `zrhp` + `ezsp` + `znp` + `remote-radio` | `--sim` / `--serial` / `--tcp` (ZRHP); `--backend ezsp --sim` (симулированный NCP EZSP, `serve`) или `--tcp` (удалённый NCP EmberZNet); `--backend znp --sim`, `--serial PATH` (стик-координатор TI Z-Stack 3.x.0) или `--tcp` (удалённый; `serve`); `probe` (что работает на радио на `--serial` или `--tcp`, в JSON) |
| `zrh-donglem` (Dongle Max) | `ezsp` + `zrhp` (hub-app `ezsp`, `zrhp`, `advanced`, `ota-store`), `remote-radio` (по умолчанию; `--no-default-features`: сборка без неё); `zrh-slzb06` — то же без `remote-radio` (`--features remote-radio` добавляет) | приложение хаба на стоковом NCP EmberZNet от SONOFF или на NCP zigbee-rs на MG24, определяется при загрузке (`ncp_backend`; `docs/dongle-max.md`) |
| `zrh-s31hub` (ESP32-S31) | `zrhp` + `ezsp` (свой workspace) | NCP zigbee-rs внутри процесса или донгл в USB-порту хоста (ZRHP, затем EZSP, определяется; `docs/esp32-s31.md`) |
| `zrh-lite` (lite-редакция, HMG-01 Plus) | только `zrhp` (features шлюза `lite`, `zrhp`: hub-app `zrhp`, `ota`) | приложение хаба на NCP ZRHP zigbee-rs на CC2652P7 (`docs/lite-edition.md`); без кода EZSP, ZNP, MQTT, TLS и удалённого радио (CI проверяет символы) |
| `zrh-lite-znp` (lite-редакция, HMG-01 Plus) | только `znp` (features шлюза `lite`, `znp`: hub-app `znp`, `ota`) | приложение хаба на координаторе Z-Stack 3.x.0 от Koenkk на CC2652P7; без кода ZRHP (hub-ncp, zigbee-zrhp), EZSP, MQTT, TLS и удалённого радио (CI проверяет символы) |
| `zrh-zbbp` (lite-редакция с поддержкой PSRAM, Zigbee Bridge Pro) | только `znp` (feature шлюза `lite-znp`, как у `zrh-lite-znp`) | то же приложение, собранное с поддержкой PSRAM на пинах платы (профиль с PSRAM, атомики Rust без S32C1I), для сборки Z-Stack 3.x.0 от Tasmota на CC2652P1F (`docs/zbbridge-pro.md`); те же проверки символов |
| `zrh-pr2` (SONOFF ZBBridge-PR2) | как у `tbr-hub` (`zrhp`, `remote-radio`) с `board-pr2` и features образов 8 МБ (`mqtt`, `advanced`, `ota-store`, `catalog-fetch`) | хаб платы Thread BR на ESP32-S3 в PR2: его пины UART (переставлены; RTS/CTS на GPIO15/16, 2 Мбод), два светодиода и зуммер; таблица safeboot 16 МБ; версия приложения `zrh-pr2-<version>` (`firmware/hub/sdkconfig.pr2`) |
| `zrh-pr2-matter` (SONOFF ZBBridge-PR2, экспериментально) | как у `zrh-pr2` с `matter-bridge` | `zrh-pr2` с мостом Matter (rs-matter, тестовые сертификаты, `docs/matter-bridge.md`); IPv6 (`firmware/hub/sdkconfig.matter`); версия приложения `zrh-pr2-matter-<version>`, id релизной платы `sonoff-zbbridge-pr2-matter` (собственный канал обновлений); единственный образ с Matter (релизный скрипт проверяет каждый ELF) |
| `zrh-gw90` (lite-редакция на 16 МБ, AVATTO GW90-TI) | только `znp` (features шлюза `lite-znp`, `catalog-full`, `ota-store`) | приложение `zrh-lite-znp` с кодом банков полного каталога и хранилищем OTA-образов Zigbee, для координатора Z-Stack 3.x.0 на CC2652P (`docs/avatto-gw90.md`); те же проверки символов |
| `zrh-gw03` (lite-редакция с EZSP, eWeLink ZB-GW03) | только `ezsp` (feature шлюза `lite-ezsp` = `lite`, `ezsp-backend`, `gecko-stream`: hub-app `ezsp`, `ota`) | приложение хаба на NCP EmberZNet 6.7+ на EFR32MG21, подписанную прошивку которого он передаёт потоком через Gecko bootloader (`docs/zb-gw03.md`); без кода ZRHP (hub-ncp, zigbee-zrhp), ZNP, инструментов MG24 (`ncp`, `files`), ROM-загрузчика TI, MQTT, TLS и удалённого радио (CI проверяет символы) |
| `zrh-s3-mg21` (Egony S3-MG21) | только `ezsp` (feature шлюза `ezsp-backend`, `gecko-stream`, `hubdata`, `safeboot`, `ota`, `health-extras`, `mqtt-lite`, `examples`: hub-app `ezsp`, `ota`) | приложение хаба с PSRAM на ESP32-S3 платы (атомики Rust без S32C1I), на NCP EmberZNet на EFR32MG21 по UART1 с RTS/CTS, прошивку которого он передаёт потоком через Gecko bootloader (`docs/egony-s3-mg21.md`); таблица safeboot 4 МБ для S3, свой updater; без кода ZRHP (hub-ncp, zigbee-zrhp), ZNP, инструментов MG24, ROM-загрузчика TI, Ethernet, TLS и удалённого радио (CI проверяет символы) |

```sh
cargo test -p hub-app                                                       # ZRHP, OTA store, remote radio (defaults)
cargo test -p hub-app --no-default-features --features zrhp,remote-radio    # the 4 MB images' app
cargo test -p hub-app --no-default-features --features zrhp,ezsp,ota-store  # without the remote radio (SLZB-06)
cargo test -p hub-app --no-default-features --features zrhp,ota             # the lite edition's app (zrh-lite)
cargo build -p hub-app --no-default-features --features znp,ota             # zrh-lite-znp's app
cargo test -p hub-app --features ezsp                                       # + EZSP: one suite on both backends
cargo test -p hub-app --features ezsp,znp                                   # + ZNP: the suite on all three
cargo build -p hub-app --no-default-features                                # an app without a backend
hubctl --backend ezsp --sim --sim-devices serve                             # the app on the EZSP simulated NCP
hubctl --backend znp --serial /dev/ttyUSB0 serve                            # the app on a Z-Stack coordinator stick
```

## Поддержка устройств

Спецификация (черновик, только дизайн): [`docs/device-support.md`](docs/device-support.ru.md),
примеры определений: [`definitions/examples/`](definitions/examples/),
инструменты замеров: [`tools/herdsman-coverage/`](tools/herdsman-coverage/),
прототип компилятора: [`tools/zdefc-proto/`](tools/zdefc-proto/).

- **Три уровня, ни один не требует перепрошивки хаба.** (a) Generic ZCL: после
  interview хаб сам создаёт сущности из стандартных кластеров (On/Off, Level,
  Color, датчики, IAS, метеринг, батарея, термостат, шторы, замки…) и
  настраивает binding/reporting, как ZHA. (b) Декларативные определения
  (данные, а не код): совпадение по производителю/модели/отпечатку (в том числе
  по маске), атрибуты производителя, датапоинты Tuya EF00, команды/события и
  небольшой язык выражений, компилируемый в проверяемый байткод без циклов.
  (c) YAML → детерминированный CBOR с хешем; YAML компилируется только на
  клиенте (CLI и WASM в UI), хаб принимает CBOR; генератор из
  zigbee-herdsman-converters выдаёт отчёт о покрытии.
- **Приоритет слоёв:** пользовательское определение > самоописание устройства >
  каталог > generic; каталог может понизить самоописание у заведомо
  неисправной прошивки.
- **Каталог:** отдельный репозиторий `faronov/zigbee-rs-definitions`, релизы
  GitHub (манифест, 256 шардов, банки для 4 МБ и 8 МБ), подпись Ed25519 ключом
  из секретов GitHub Actions. В банк для 4 МБ попадают только полностью
  переведённые определения, отобранные по популярности (упоминания модели в
  issues Z2M/ZHA, `tools/herdsman-coverage/popularity.py`); на платах 4 МБ
  дополнительно 64 КиБ под пользовательские и скачанные определения, на 8 МБ —
  банки 2 × 576 КиБ и 128 КиБ локальных определений.
- **zigbee-rs использует manufacturer code 0x6D6B** (регистрация в CSA не
  планируется, риск коллизии описан): кластер самоописания Device Schema
  0xFC6B, настройки 0xFC6C. Схема отдаётся кусками по 48 байт через обычный
  Read Attributes и генерируется при сборке из `#[derive(ZclSettings)]`.
- **Green Power:** синк работает на NCP (`NCP_SINK`, уровень безопасности 0x00
  с предупреждением в UI для незащищённых GPD); хаб разбирает `EVT_GP_*`:
  идентификация по SrcID/DeviceID/Manufacturer+Model ID, generic-уровень GP,
  GP-определения (FlowerX GP, BGT1 GP, GP-датчик и выключатель zigbee-rs),
  таблица Model ID под 0x6D6B; каждый отчёт обновляет last_seen и состояние.
  Трансляция на NCP — только возможный будущий локальный запасной путь.
- **Модель сущностей один-в-один с Home Assistant** (платформы, device/state
  class, единицы, config/diagnostic), чтобы будущая интеграция HA была тонким
  мостом.
- **Замерено** на zigbee-herdsman-converters 26.130.0 (4 664 определения):
  55,1 % полностью декларативны (generic 41,7 % + Tuya 13,4 %), ещё 26,1 %
  требуют вендорских шаблонов (порядок: Hue light — один шаблон закрывает 583,
  затем Lumi, затем специфика Tuya), 18,8 % — произвольный JS. Таблицы DP Tuya
  декларативны на 79 %.
- **Размеры:** простые определения — 120–320 Б CBOR; банк 256 КиБ вмещает
  ~2 000 сжатых определений (~83 Б на определение в deflate-блоке, всего
  ~226 КиБ); на 8 МБ банк 576 КиБ вмещает всё переводимое (~365 КиБ).
- **Движок** ([`crates/hub-devices`](crates/hub-devices/README.ru.md), пока
  только хост-тесты): опрос → отпечаток → разрешение слоёв → сущности со
  стабильными uid `<device>:<endpoint>:<key>`, generic-уровень ZCL с
  умолчаниями отчётов, определения в виде CBOR от zdefc через `zdef`
  (выражения на VM zdef), Tuya EF00 с синхронизацией времени и magic packet,
  самоописание через чанки ZRDS, Green Power (generic-уровень, GP-определения,
  GP-привязки на устройстве через ZRHP 0x0A08–0x0A0D или на хабе),
  доступность, события и модель WebSocket API. Движок sans-IO за трейтом
  `ZigbeeTransport`; адаптер к хост-ядру этапа 1 — следующий шаг.

## Структура

| Путь | Что |
|---|---|
| `crates/hub-devices` | Движок устройств и сущностей (`std`, sans-IO): кодек ZCL/ZDO, опрос, generic-уровень, разрешение слоёв, рантайм сущностей, Tuya EF00, Green Power и GP-привязки, модель WebSocket API; golden-сценарии и property-тесты |
| `crates/hub-coord` | Граница бэкенда координатора (`std`, без крейтов протоколов бэкендов): запросы и результаты, события, ошибки, возможности, идентичность сети, трейты администрирования и типы APS/Green Power, которыми обменивается движок (реэкспортируются `hub-devices`); см. `docs/coordinator-boundary.md` |
| `crates/hub-core` | Переносимое ядро `no_std`: разводка платы (`board`) и профили плат (`profile`: Thread BR, SONOFF Dongle-M), разметки флеша (`layout`), пределы буферов (`resources`), логика esptool DTR/RTS → EN/BOOT (`lines`), реэкспорт `zigbee-zrhp` за фичей `zrhp` (git-зависимость от faronov/zigbee-rs, зафиксированная ревизия) |
| `crates/hub-web` | Встроенный веб-интерфейс: статическая страница (`web/index.html`) и вкладки, которые она загружает по требованию (`web/ui/*.html`), сжатые gzip в `build.rs` |
| `crates/hub-ota` | OTA-сервер Zigbee (кластер 0x0019): формат OTA-файла, потоковые образы, хранилище образов (область флеша в `hubdata` или `files`), автомат сервера, симулированный OTA-клиент ([`docs/ota.md`](docs/ota.ru.md)) |
| `crates/hub-app` | Этап 2: движок на бэкенде координатора (`Backend`: ZRHP с фичей `zrhp`, EZSP с `ezsp`), транспорт, реестр устройств в хранилище хоста и владение им (решение `NcpNv` для EZSP), поток приложения с сессиями API, проверка каталога (доверенные ключи) |
| `crates/hub-ezsp` | Хост ASH + EZSP для NCP EmberZNet (EZSP 8–18), симулированный NCP, бэкенд координатора EZSP ([`docs/ezsp-backend.md`](docs/ezsp-backend.ru.md)) |
| `crates/hub-znp` | Хост TI MT (ZNP) для прошивки координатора Z-Stack 3.x.0 (CC2652P/P7, CC1352P, CC2674P10), симулированный NCP Z-Stack, бэкенд координатора ZNP ([`docs/znp-backend.md`](docs/znp-backend.ru.md)) |
| `crates/hub-mqtt` | MQTT-мост, совместимый с Zigbee2MQTT: топики, сообщения и exposes из сущностей хаба, MQTT discovery HA, поток моста с переподключениями; MQTT-клиент для компьютера и тестовый брокер |
| `crates/hub-ncp` | Этап 1: переносимое ядро ZRHP-хоста (`std`): драйвер линка, сессии и восстановление, клиентский API, жизненный цикл NCP, потоковая передача `FW_*`, журнал хранилища хоста, симулированный NCP (`sim`) |
| `crates/hub-host` | Хаб на ОС общего назначения (`hubctl`, демон Linux): HTTP-сервер с веб-интерфейсом и WebSocket API, NCP на последовательном порту (управление потоком, сброс DTR/RTS) или удалённое радио по TCP, симулированные устройства |
| `firmware/linux` | `zigbee-rs-hub`, демон для Linux: конфигурация, каталог данных, радио и бэкенд (автоопределение), юнит systemd, правила udev, Dockerfile ([docs/linux.md](docs/linux.ru.md)) |
| `tools/hubctl` | Этап 1: `hub-ncp` на компьютере: настоящий NCP через мост или `--sim`; приложение хаба на симулированном NCP EZSP (`--backend ezsp --sim`) |
| `fuzz/` | Цели cargo-fuzz (libFuzzer, nightly) для парсеров: кадры NCP (ASH/EZSP, MT, ZRHP), ZCL/ZDO от устройств через движок, WebSocket API, ответы mDNS, OTA-файлы, бэкапы и файлы миграции, журнал хранилища, банки определений; отдельный workspace, workflow CI `fuzz.yml` ([fuzz/README.md](fuzz/README.ru.md)) |
| `firmware/bridge` | Прошивка S3 этапа 0 (`tbr-bridge`, esp-idf-svc + esp_tinyusb); заодно библиотека — режим `tbr-hub` по умолчанию |
| `firmware/hub` | Прошивка S3 этапа 1 (`tbr-hub`): режим моста (по умолчанию) и режим хаба; таблицы разделов 4 МБ / 8 МБ для подготовки плат |
| `firmware/espapp` | Общий для прошивок хаба слой ESP-IDF (`zrh-espapp`): куча в PSRAM, регистраторы паник, окна флеша, HTTP-сервер, WebSocket API, кольцо логов и SNTP, флеш каталога, транспорт MQTT |
| `firmware/gateway`, `firmware/donglem` | Прошивка SONOFF Dongle Max (классический ESP32 + EFR32MG24): приложение хаба на бэкенде EZSP или ZRHP (выбирается при загрузке), его данные в разделе `files` SONOFF после занятия, Ethernet/Wi-Fi, самообновление, замена прошивки MG24 через его Gecko bootloader (EmberZNet ⇄ NCP zigbee-rs; на оборудовании ещё нет), светодиод, кнопка (permit join), линии и проверки MG24, возврат к прошивке SONOFF; работает на неизменённой таблице разделов SONOFF (`docs/dongle-max.md`) |
| `firmware/s31hub` | Хаб на ESP32-S31 (`zrh-s31hub`, шаг H4 трека хоста на S31): приложение хаба на `zrh-espapp` с NCP ZRHP zigbee-rs внутри процесса на радио 802.15.4 в S31 (`esp-idf-radio`, `ncp-coordinator-app`; бэкенд ZRHP хаба через канал в памяти), Ethernet RGMII (YT8531), необязательная станция Wi-Fi; отдельный workspace на ESP-IDF v6.1.1 и upstream nightly для `riscv32imafc-esp-espidf`, а все остальные образы остаются на v5.5.6 ([docs/esp32-s31.md](docs/esp32-s31.ru.md)) |
| `tools/make-app-image.sh` | ELF → образ приложения ESP (те же аргументы `elf2image`, что в ESP-IDF; `CHIP=esp32` для Dongle-M, `CHIP=esp32s31` для S31), необязательный предел размера |
| `tools/make-otadata.py` | Один сектор `otadata`, выбирающий OTA-слот (первая прошивка Dongle-M) |
| `tools/check-s32c1i.sh` | Падает, если в Rust-коде ELF прошивки есть compare-and-set на S32C1I (запись SCOMPARE1, затем S32C1I в пределах 4 инструкций одного прямого участка; в собственных байтах каждой функции, по адресу и размеру её символа; не на литеральных словах; Rust — по таблице строк или искажённому имени). Данные, декодированные как инструкции (одиночные S32C1I/SCOMPARE1), перечисляются, но не считаются. CI запускает его на каждом ELF S3 и Dongle-M и на положительном контроле (`tools/s32c1i-control`, собран с S32C1I: каждый из шести его атомиков должен найтись) |
| `tools/size-report.py` | Разбор размера прошивки по ELF: байты по компонентам / библиотекам ESP-IDF и по крейтам Rust (код и rodata во флеше, IRAM, DRAM), крупнейшие символы |
| `tools/flow/` | Проверка резервных линий, тестовая программа UART для H2 (только в RAM) и замеры управления потоком (`reserved_lines.py`, `h2-uart-test/`, `flow_test.py`); перепрошивка S3 без кнопок `S3_MAC=<MAC> s3_reflash.sh IMAGE TAG [4mb-dev or 8mb]` (смещение приложения берётся из таблицы разделов на устройстве через `s3_partition.py`; другая разметка отклоняется) |
| `docs/device-support.md` | Дизайн поддержки устройств: уровни, формат определений, язык выражений, самоописание, Green Power, модель сущностей, бюджеты |
| `docs/ota.md` | OTA-сервер Zigbee: поведение, хранилище образов, клиенты и онлайн-индекс, выводы по NCP, OTA-файлы для устройств zigbee-rs |
| `definitions/examples/` | Примеры определений устройств (исходная форма YAML) |
| `tools/herdsman-coverage/` | Замер покрытия и размеров определений zigbee-herdsman-converters (Node + Python) |
| `tools/zdefc-proto/` | Прототип компилятора определений на Python (YAML → CBOR, байткод выражений) |

## Выбор фреймворка: esp-idf-svc (`std`), а не esp-hal

Хабу на S3 нужны: Wi-Fi и Ethernet W5500, TLS, HTTP-сервер с переходом на
WebSocket, куча в PSRAM, NVS/OTA, USB-стек устройства и драйвер UART с приёмом
через IRAM/DMA. В ESP-IDF всё это есть в виде поддерживаемых компонентов,
используемых в продуктах (`esp_wifi`, драйвер W5500 в `esp_eth`, mbedTLS,
`esp_http_server` с поддержкой WebSocket, malloc из SPIRAM, `app_update`,
TinyUSB, драйвер UART с `CONFIG_UART_ISR_IN_IRAM`), а esp-idf-svc даёт к ним
безопасный доступ из Rust со `std` (потоки, `std::sync`, `std::net`). У
`zigbee-zrhp` уже есть фича `std` именно для такого хоста. esp-hal + embassy
привлекательны (без C, async), но WebSocket-хаб пришлось бы собирать из более
молодых крейтов: Wi-Fi (esp-radio), W5500 (embassy-net-wiznet), TLS и
HTTP/WS-сервер. Поэтому практичная основа — esp-idf-svc. Тот же выбор записан
в спецификации ZRHP (12.4).

esp-idf-svc закреплён точно на `=0.54.2` во всех крейтах прошивки (размеры
образов, стеки и атомики проверяются на этой сборке). MQTT-транспорт
(`record_error` в `firmware/espapp/src/mqtt.rs`) берёт причину события
ошибки esp-mqtt (код возврата CONNACK, ошибку ESP-TLS, errno сокета) из
`EventPayload::Error(&EspMqttError)` версии 0.54.

## Факты о плате (сверены с источниками Espressif)

Источники: документация esp-thread-br «Hardware Platforms» (распределение GPIO)
и схема платы v1.3 (`esp_thread_br_zigbee_gw_schematics_v1.3.pdf`, блок
«Interface»). Обе совпадают с таблицей в спецификации ZRHP:

| Сигнал | S3 | Связь | H2 |
|---|---|---|---|
| UART S3 TX → H2 RX | GPIO18 | R17 | GPIO23 (U0RXD) |
| UART S3 RX ← H2 TX | GPIO17 | R16 | GPIO24 (U0TXD) |
| Сброс H2 | GPIO7 | R14 | EN (подтяжка R2 10 кОм, C5 1 мкФ) |
| Стрэп загрузки H2 | GPIO8 | R15 | GPIO9 (кнопка + внутренняя подтяжка; у GPIO8 подтяжка R3 10 кОм) |
| PTA request / priority / grant / tx_line | GPIO12 / 10 / 13 / 11 | R23 / R21 / R24 / R22 | GPIO0 / 2 / 1 / 3 |
| Резерв (запаяны, проверено в обе стороны; используются для RTS/CTS) | GPIO6 / 5 / 4 | R18 / R19 / R20 | GPIO12 / 4 / 5 |
| W5500 (дочерняя плата, SPI2) | SCLK 21, MOSI 45, MISO 38, CS 41, INT 39, RST 40 | | |

Замерено на плате в hwlab (ранний образец):

- Флеш S3: **4 МБ** (Zbit 5e4016, SFDP подтверждает), а не 8 МБ — в таблице
  заказа Espressif указано 4 МБ «в некоторых ранних образцах»; в продаже платы
  с 8 МБ. Стоковый образ размечен под 4 МБ (ota_0/ota_1 по 1,6 МБ, `rcp_fw`
  500 КБ). Поэтому хаб должен поддерживать оба размера (см. «Разметка флеша
  S3»). PSRAM: модуль на лабораторной плате — **ESP32-S3-WROOM-1 N4R8**
  (маркировка M0N4R8: флеш 4 МБ, **8 МБ octal PSRAM** в кристалле
  ESP32-S3R8). Сборки до hub 0.1.3 поддерживали только quad PSRAM, поэтому
  плата работала без PSRAM. На других платах встречаются N4R2 (2 МБ quad, у
  пользователя), в продаже — N8R2/N8R8; смотрите маркировку модуля или
  `esptool chip-id` («Embedded PSRAM 8MB»/«2MB»).
- H2: ESP32-H2 **ревизии v0.1**, флеш **4 МБ** (GigaDevice c84016). Это
  закрывает открытый в спецификации вопрос 2 МБ/4 МБ для этой платы; NCP
  всё равно определяет размер при работе (решение N4 спецификации).
- R18, R19 и R20 запаяны (2026-11-19, `tools/flow/reserved_lines.py`):
  каждый пин S3, выставленный в 0/1, читался на H2 (ROM-загрузчик,
  `GPIO_IN`), и каждый пин H2, выставленный в 1/0, читался на S3.
- Стоковые прошивки: `esp_ot_br` в ota_0 на S3; `esp_ot_rcp` (OpenThread RCP,
  собран под 2 МБ) на H2 и его копия в разделе `rcp_fw` на S3.

### Разметка флеша S3

S3 **не хранит образы NCP**: откат NCP живёт на H2 (A/B-слоты приложения,
`FW_*` в неактивный слот, пробная загрузка, `FW_CONFIRM`, откат загрузчиком
H2; решение ZRHP N6 с поправкой от 2026-11-18). Updater H2 через его
ROM-загрузчик (`ncp/update/*`, «Обновление хаба и его радио» ниже) держит
прошиваемый образ только в RAM.

**Продукт — платы с 8 МБ** (решение от 2026-11-20): два слота приложения по
3 МиБ с A/B OTA и один раздел данных. **Ранние образцы с 4 МБ** (плата
hwlab) получают **разработческую разметку**: один слот приложения, без OTA
(прошивка и восстановление через hwlab / USB-Serial-JTAG), мост этапа 0
остаётся отдельным образом для работы с H2. Хаб определяет размер флеша при
загрузке и проверяет, что таблица ему соответствует (`hub_core::layout`):
таблица хаба для другого размера или разделы за концом флеша — фатальная
ошибка (хаб не запускается); чужая таблица (штатная, на время запуска) —
работа с хранилищем хоста в RAM. Таблицы: `firmware/hub/partitions-8mb.csv`,
`partitions-4mb-dev.csv`; бинарники — `tools/make-partition-table.sh`.

| Раздел | 8 МБ, продукт | 4 МБ, разработка |
|---|---|---|
| загрузчик | 0x000000, 32 КиБ | так же |
| таблица разделов | 0x008000, 4 КиБ | так же |
| `nvs` (Wi-Fi, калибровка PHY, мелкие настройки) | 0x009000, 24 КиБ | так же |
| `otadata` | 0x00F000, 8 КиБ | — |
| `phy_init` | 0x011000, 4 КиБ | 0x00F000, 4 КиБ |
| дамп ядра | 0x012000, 56 КиБ | 0x2F0000, 64 КиБ |
| приложение хаба | `ota_0` 0x020000 и `ota_1` 0x320000, **по 3 МиБ** | `factory` 0x010000, **2 944 КиБ** |
| `hubdata` (журнальное хранилище) | 0x620000, 1 920 КиБ | 0x300000, 1 МиБ |

`hubdata` разработческой разметки вмещает области на 896 КиБ из
device-support 16.1 (журнал хранилища ZRHP-хоста 128 КиБ, конфигурация
32 КиБ, база конвертеров 2 × 256 КиБ, локальные определения 64 КиБ) и
запас. CI проверяет приложение хаба на оба слота (3 МиБ и 2 944 КиБ); сборка
с приложением — 2,1 МиБ (см. «Этап 2»). Штатный `esp_ot_br` занимает 1,6 МБ
*вместе* с OpenThread, который хабу не нужен.

**База конвертеров.** Определения устройств — декларативные данные,
обновляются без OTA приложения: компактные CBOR-записи (идентификаторы модели
и производителя, сущности, сопоставление кластеров/атрибутов, масштабирование
значений и таблицы enum, reporting и ссылки на generic-обработчики,
скомпилированные в приложение). Кода в базе нет. Оценка вместимости одного
банка 256 КиБ со словарями ключей, вендоров и идентификаторов обработчиков и
индексом примерно 18 Б на определение:

| Вид определения | Размер CBOR | В банке, без сжатия | В банке, deflate по блокам 4 КиБ (≈ 2–2,5×) |
|---|---:|---:|---:|
| Простое (лампы, розетки, датчики на стандартных кластерах) | 150–250 Б | ~1 000–1 500 | ~2 500–3 500 |
| Сопоставления датапоинтов в стиле Tuya | 600–1 200 Б | ~200–400 | ~500–1 000 |
| Реальная смесь (в среднем ≈ 300 Б) | | **~800** | **~1 600–2 000** |

Полный каталог zigbee-herdsman-converters (≈ 4 500+ определений, примерно
1,3–1,5 МБ без сжатия) не помещается на плату с 4 МБ даже сжатым и в двух
банках. На 4 МБ — отобранный набор плюс определения, скачиваемые по требованию
для сопряжённых устройств (в доме редко больше ~100 разных моделей). На 8 МБ
(`hubdata` 1 920 КиБ) весь каталог помещается сжатым, в двух банках.

**Вариант (не решено): свободный флеш H2 как хранилище хоста через ZRHP BULK.**
При разметке H2 на 4 МБ из спецификации (два слота по 1,875 МиБ) свободного
места почти нет; ~1,8–2 МБ освобождаются, только если на H2 с 4 МБ оставить
слоты по 896 КиБ–1 МиБ.

- Плюсы: около 2 МБ дополнительно без изменения железа; переживает
  перепрошивку хаба и изменение разделов S3; можно хранить каталог
  конвертеров, бэкапы или логи; флеш S3 остаётся под приложение.
- Минусы: данные хаба зависят от NCP (перепрошивка через ROM, замена чипа или
  смена разметки могут их потерять); 460 800 бод — это около 40 КБ/с, общие с
  трафиком Zigbee и кредитами, поэтому для произвольного доступа нужен кэш на
  S3; стирание флеша на одноядерном H2 останавливает выборку из флеша и может
  нарушить тайминги MAC; в спецификации понадобятся новый тип объекта BULK,
  согласование ёмкости и правила на случай пропадания питания; только для
  модулей H2 на 4 МБ; не переносится на другие NCP.

## Этап 0: `tbr-bridge`

### Почему USB OTG, а не USB-Serial-JTAG

Блок USB-Serial-JTAG (USJ) на S3 не сообщает прошивке состояние DTR/RTS и
параметры линии (в карте регистров S3 их нет; в C6/H2 их добавили), а FIFO
его CDC-эндпоинта — 64 байта. Поэтому мост работает на контроллере USB OTG
S3 с TinyUSB (`espressif/esp_tinyusb` 1.7.6), который сообщает
SET_CONTROL_LINE_STATE и SET_LINE_CODING. Оба делят один внутренний USB PHY на
разъёме USB2, поэтому **пока работает мост, USJ (а с ним и доступ hwlab к
JTAG/флешу S3) пропадает** — см. «Восстановление».

### USB-интерфейс

VID 0x303a, PID 0x4002, серийный номер = заводской MAC S3 (12
шестнадцатеричных цифр, ниже `<MAC>`). macOS называет порты по серийному номеру и номеру интерфейса:

| Порт (на этой плате) | Назначение |
|---|---|
| `/dev/cu.usbmodem<MAC>1` | CDC 0: прозрачный мост к UART H2 |
| `/dev/cu.usbmodem<MAC>3` | CDC 1: консоль управления (текст, любая скорость) |

CDC 0:

- Байты проходят в обе стороны. H2 → хост: драйвер UART с прерыванием в IRAM,
  приёмное кольцо 16 КиБ, порог RX FIFO 64 Б и таймаут 2 символа, читает поток
  с приоритетом 20 в TX FIFO TinyUSB 4 КиБ. Хост → H2: RX FIFO TinyUSB (4 КиБ)
  → передающее кольцо UART 8 КиБ; когда оно заполнено, мост перестаёт читать
  и USB отвечает хосту NAK (обратное давление, без потерь).
- Параметры линии от хоста задают скорость UART, число бит данных, чётность и
  стоп-биты (применяются только при изменении, см. «Статус»).
- DTR/RTS управляют H2 как классическая схема автосброса esptool:
  `EN low = RTS && !DTR`, `BOOT low = DTR && !RTS`; (0,0) и (1,1) оставляют H2
  работать, поэтому открытие порта (обе линии выставлены) и его закрытие
  никогда не сбрасывают H2. EN и BOOT — открытый сток с подтяжками, поэтому
  не конфликтуют с кнопками H2. Отключить сопоставление можно командой
  консоли `lines off`, если хост дёргает линии модема для других целей.
- После каждого сброса ROM H2 печатает лог загрузки на 115 200; стоковый RCP и
  ZRHP NCP затем работают на 460 800 8N1.
- Аппаратное управление потоком (RTS/CTS) **включено по умолчанию** с 0.2.0,
  см. «Управление потоком UART». Когда оно включено и порт на хосте открыт,
  данные H2 → хост не теряются: мост ждёт хост, а RTS приостанавливает H2.

Консоль (CDC 1): `help`, `info` (скорость, формат кадра, уровни EN/BOOT,
счётчики байт и потерь), `h2 reset`, `h2 boot` (ROM-загрузчик: BOOT low,
импульс EN 20 мс, BOOT отпускается через 100 мс после EN), `h2 hold` /
`h2 release`, `baud <rate>`, `lines on|off`, `flow on|off`, `stats reset`,
`gpio` / `gpio <4|5|6> high|low|in|pu|pd` (тестовый доступ к резервным
линиям; выключает flow), `diag` (метки потоков и последний перезапуск
супервизором), `s3 usj` (синоним `s3 download`: вернуть USB PHY в
USB-Serial-JTAG, приложение продолжает работать с выключенным мостом),
`s3 reset`. `info` показывает также пины управления потоком и счётчики
переполнений RX FIFO, заполнения кольца, ошибок кадра и чётности UART.

Поток-супервизор перезапускает S3, если цикл консоли стоит 15 с или колбэк
TinyUSB застрял в коде моста на 5 с; перед этим он сохраняет метки и
состояния задач FreeRTOS в RTC-память для `diag`.

### Управление потоком UART (RTS/CTS)

Резервные перемычки 0 Ом несут аппаратное управление потоком (все запаяны,
см. «Факты о плате»):

| Сигнал | S3 | Связь | H2 |
|---|---|---|---|
| S3 RTS → H2 CTS | GPIO4 (RTS UART1) | R20 | GPIO5 (U0CTS через матрицу GPIO, подтяжка вниз) |
| H2 RTS → S3 CTS | GPIO5 (CTS UART1, подтяжка вниз) | R19 | GPIO4 (U0RTS через матрицу GPIO) |
| запасная | GPIO6 | R18 | GPIO12 |

- S3: ESP-IDF `uart_set_hw_flow_ctrl(CTS_RTS)`, RTS снимается при 100 из
  128 байт RX FIFO. На CTS подтяжка вниз, поэтому прошивка H2 без управления
  потоком (пин не управляется) никогда не блокирует передачу S3. `flow off`
  держит RTS S3 в 0 («готов») и игнорирует CTS.
- H2 (что настраивает BR-вариант NCP): U0RTS на GPIO4, U0CTS на GPIO5 с
  подтяжкой вниз, `rx_flow_en` с порогом около 96 байт, `tx_flow_en`. Оба
  GPIO — входы в ROM-загрузчике H2 и не являются стрэпами (даташит ESP32-H2
  v1.3: GPIO8, GPIO9, GPIO25), так что esptool через мост работает как
  раньше. GPIO4/5 — это площадки MTCK/MTDI; JTAG на площадках по умолчанию
  не выбран (выбран USB-JTAG), так что использовать их как GPIO ничего не
  стоит.

**Замеры** (2026-11-19, мост 0.2.2, `tools/flow/flow_test.py`; на H2
работает тестовая программа только в RAM, загруженная через ROM-загрузчик,
во флеш H2 ничего не пишется; передачи по 256 КиБ, 128 КиБ для случая с
остановками):

| Скорость | Flow | S3→H2 поток | S3→H2, H2 стоит 30 мс каждые 4 КиБ (прерывания выключены) | H2→S3 поток | H2→S3, хост пауза 1 с каждые 32 КиБ |
|---:|---|---:|---|---:|---|
| 460 800 | выкл | 43,8 КиБ/с, 0 потерь | **потеряно 30 018 Б** (27 переполнений FIFO) | 45,1 КиБ/с, 0 потерь | 0 потерь |
| 460 800 | вкл | 43,9 КиБ/с, 0 потерь | **0 потерь**, 33,9 КиБ/с | 45,1 КиБ/с, 0 потерь | 0 потерь |
| 921 600 | выкл | 87,8 КиБ/с, 0 потерь | **потеряно 50 063 Б** (20 переполнений) | 90,2 КиБ/с, 0 потерь | 0 потерь |
| 921 600 | вкл | 87,6 КиБ/с, 0 потерь | **0 потерь**, 50,5 КиБ/с | 90,2 КиБ/с, 0 потерь | 0 потерь |
| 2 000 000 | выкл | 176,0 КиБ/с, 0 потерь | **потеряно 76 296 Б** (13 переполнений) | 196,0 КиБ/с, 0 потерь | 0 потерь |
| 2 000 000 | вкл | 176,0 КиБ/с, 0 потерь | **0 потерь**, 77,3 КиБ/с | 196,0 КиБ/с, 0 потерь | 0 потерь |

- Поток идёт примерно на 95 % (H2→S3) и 88 % (S3→H2, планирование USB) от
  скорости линии; UART S3 ни разу не переполнился (`info`: 0 переполнений
  FIFO, 0 потерь, 0 ошибок кадра за все прогоны).
- Без управления потоком H2, который не читает 30 мс, теряет данные на любой
  скорости (его RX FIFO — 128 байт: 2,8 мс на 460 800, 0,64 мс на 2 Мбод).
  С RTS/CTS ничего не теряется, S3 просто ждёт.
- Случай с паузой хоста не теряет данные в обоих режимах: macOS продолжает
  читать CDC-эндпойнт в буфер tty, пока приложение спит, поэтому до S3
  пауза не доходит. Остановка на стороне S3 покрыта конструкцией (мост ждёт
  хост, кольцо 16 КиБ заполняется, RTS приостанавливает H2), но не измерялась.


### Прошивка H2 через мост (для работы zrhp-ncp)

Порт `/dev/cu.usbmodem<MAC>1`, сброс esptool по умолчанию (у моста не
PID 0x1001, поэтому esptool использует классическую последовательность
DTR/RTS (classic/UnixTight), которую мост переводит в EN/BOOT). ROM
синхронизируется на 115 200, затем esptool переключается на скорость из `-b`:

```sh
esptool --chip esp32h2 --port /dev/cu.usbmodem<MAC>1 flash-id
esptool --chip esp32h2 --port /dev/cu.usbmodem<MAC>1 -b 460800 \
  write-flash --flash-size 4MB 0x0 bootloader.bin 0x8000 partition-table.bin 0x10000 app.bin
# --after hard-reset (default) boots the new image: RTS pulse with DTR released.
```

Эквивалент вручную (порт консоли): `h2 boot` → протокол ROM на 115 200 через
CDC 0 → `h2 reset` для обычной загрузки. Затем откройте CDC 0 на 460 800
(pyserial по умолчанию ставит DTR=RTS=1, сброса нет) для работы с NCP;
`h2 reset` или импульс RTS при DTR=0 сбрасывает NCP.

Сначала сделайте бэкап стокового образа H2.

### Сборка

Xtensa Rust 1.97.0.0 из espup (`rust-version` воркспейса). macOS Intel:
у esp-rs/rust-build нет сборок `x86_64-apple-darwin` после 1.90.0.0;
соберите ветку `esp-1.97.0.0` репозитория esp-rs/rust с
`--experimental-targets=Xtensa` (`x.py install`, инструменты cargo, clippy,
rustfmt и src) и подключите её `rustup toolchain link esp <prefix>`.

```sh
cargo install espup ldproxy --locked
espup install --toolchain-version 1.97.0.0 --targets esp32s3 --std
. ~/export-esp.sh
cd firmware/bridge && cargo build --release      # downloads ESP-IDF v5.5.6 into .embuild
cd ../.. && tools/make-app-image.sh              # -> target/tbr-bridge-app.bin
cargo test                                       # host tests: hub-core, hub-ncp, hubctl (stable Rust)
```

### Прошивка S3 (только hwlab, без кнопок)

Этап 0 сохраняет стоковые таблицу разделов и загрузчик и заменяет только
**ota_0 по адресу 0x20000** (otadata уже выбирает ota_0). Проверенный цикл
(0.1.2 → 0.1.3, 2026-11-18):

1. Консоль моста: `s3 usj` (или `s3 download`, или `stty -f
   /dev/cu.usbmodem<MAC>3 1200`). Порты моста исчезают, примерно через
   1 с появляются `espusbjtag/303a:1001:<MAC_WITH_UNDERSCORES>` /
   `uart/cu.usbmodem…`. Приложение продолжает работать с выключенным
   мостом.
2. Защита записи в hwlab требует проверенный бэкап, совпадающий с текущим
   флешем, поэтому сначала снимите его (оба ядра на это время
   останавливаются), затем прошивайте:

   ```sh
   hwlab target flash backup --yes --device espusbjtag/303a:1001:<MAC_WITH_UNDERSCORES> --arg dir=$DIR
   hwlab target flash program --yes --device espusbjtag/303a:1001:<MAC_WITH_UNDERSCORES> \
     --config allow_flash=true --config allow_erase=true \
     --arg path=$HOME/.hwlab/artifacts/zigbee-rs-hub/tbr-bridge-<ver>-app.bin --arg address=0x20000 \
     --arg confirm=program-flash --arg backup=$DIR/esp-flash-5e4016-4096K-<sha>.bin
   ```
3. Запустите её сбросом через RTS USJ с помощью плагина `uart` в hwlab (MCP):
   `capture_start` на `uart/cu.usbmodem…` (the S3's USJ) (115200, без настроек
   `dtr`/`rts`), затем `device_invoke uart SerialTransport.set_lines
   {dtr:false, rts:false}`. Открытие порта выставляет обе линии; сброс DTR
   первым проходит как (DTR=0, RTS=1) = сброс, а отпускание RTS загружает
   приложение. Порт USJ пропадает, порты моста возвращаются. (hwlab запрещает
   сброс SoC на S3, поэтому это единственный сброс без кнопок.)

Через **MCP**-сервер hwlab образ хаба (2,4–2,5 МБ) за один вызов не
прошивается: запись идёт со скоростью около 11 КБ/с, а запрос MCP
обрывается примерно через 110 с, оставляя наполовину записанный слот
(проверено 2026-11-21). Прошивайте по частям: образ начиная со смещения
0x1000 — сырыми частями не больше 640 КиБ (`raw: true`, по адресам 0x11000,
0xB0000, …), затем снимите свежий бэкап и прошейте весь образ по 0x10000;
hwlab пропускает совпадающие секторы, так что записывается только сектор
заголовка (около 40 с). Не делайте перед этим `halt` работающего
приложения: из-за остановленного ядра срабатывает сторожевой таймер, и S3
перезагружается.

**Не перезагружайте S3 в ROM download mode из прошивки.**
`RTC_CNTL_FORCE_DOWNLOAD_BOOT` (0x6000812C, бит 0) переживает сбросы чипа
через USJ (`rst:0x15`), и ROM S3 его не снимает. Мост 0.1.0–0.1.2 использовал
его для `s3 download`, и после этого каждый сброс через RTS приводил к
`boot:0x23 DOWNLOAD`. Если такое случилось: пока S3 в ROM-загрузчике,
отправьте загрузчику `SYNC`, затем `WRITE_REG 0x6000812C = 0` через плагин
`uart` hwlab (`SerialTransport.write`, SLIP-кадры), потом сделайте сброс
через RTS. Сделано один раз 2026-11-18. Тот же симптом после BOOT + RESET
даёт защёлкнутый стрэп загрузки; его снимает только обычный RESET или
отключение питания. Для ROM download mode без кнопок используйте
последовательность esptool для USJ (DTR=1/RTS=0, затем DTR=0/RTS=1, затем обе
в 0) — она не залипает.

### Восстановление (как вернуть hwlab доступ к S3)

Биты маршрутизации PHY находятся в RTC_CNTL и переживают программный сброс и
сброс после паники, поэтому мост явно возвращает PHY в USJ:

| Путь | Результат |
|---|---|
| консоль `s3 usj` / `s3 download` или порт консоли на скорости 1200 | PHY → USJ, приложение продолжает работать с выключенным мостом (проверено) |
| USB не определился за 20 с после загрузки | PHY → USJ |
| загрузка после сбоя (паника или сброс сторожевым таймером, который увидел обработчик паники; не сброс от отладчика или программатора) | сохранённый режим хаба: хаб перезапускается (`info` показывает панику и серию сбоев; отчёт о сбое: [`docs/crash-reports.md`](docs/crash-reports.ru.md)); режим моста или четвёртый сбой подряд, каждый в первые 10 мин после загрузки: безопасный режим, TinyUSB не запускается, PHY → USJ |
| отключение питания или S3 BOOT + RESET | холодная загрузка / ROM download на USJ |

При возврате хост видит настоящее отключение и новое подключение. Мост
снимает подтяжку D+ (TinyUSB `tud_disconnect` + принудительные подтяжки) на
500 мс, переключает PHY и возвращает регистры подтяжки USJ в состояние после
сброса (`DP_PULLUP` = 1, без принудительного режима).

## Статус

- Проверено на железе с 0.1.0: определение USB, консоль, лог загрузки H2 на
  115 200, обмен spinel со стоковым RCP на 460 800, `esptool flash-id` через
  автосброс, полное чтение флеша H2 4 МБ через `read-flash`.
- Найдено на железе с 0.1.0, исправлено в 0.1.1:
  1. pyserial заново отправляет SET_LINE_CODING при каждом изменении таймаута;
     0.1.0 каждый раз перенастраивал UART (6 269 раз за два чтения), из-за
     чего второе чтение 4 МБ сорвалось. 0.1.1 применяет параметры линии только
     при изменении.
  2. `s3 download` в 0.1.0 переключал PHY без отключения: хост держал
     устаревшее OTG-устройство (ошибки транзакций) и так и не увидел USJ; для
     восстановления понадобились S3 BOOT + RESET вручную. 0.1.1 сначала
     отключается.
- 0.1.1 (`bd5ac931…`) работал на железе: три полных чтения H2 (два из них
  через 0.1.1), одинаковый SHA-256, 8,4 МБ через мост без потерянных байт,
  несмотря на 10 802 запроса SET_LINE_CODING.
- Возврат PHY в 0.1.1 отключал устройство, но USJ не подключался снова: бит
  USJ `DP_PULLUP` оставался в 0 (значение после сброса — 1). Исправлено в
  0.1.2 и проверено: USJ возвращается примерно за 1 с.
- `s3 download` в 0.1.2 оставлял `FORCE_DOWNLOAD_BOOT` выставленным (см.
  «Прошивка S3»). В **0.1.3** (`b3406de0…`) `s3 download` —
  это просто возврат PHY. Проверено без кнопок: возврат PHY → бэкап и прошивка
  через hwlab в режиме приложения → сброс через RTS → мост → возврат PHY →
  сброс через RTS → мост; после этого `esptool flash-id` на H2.
- Кнопки нужны только при залипшем стрэпе загрузки (после BOOT + RESET —
  обычный RESET) или если сама прошивка моста больше не запускается
  (BOOT + RESET для ROM download).
- **0.2.x** (2026-11-19): RTS/CTS на резервных линиях, команда `gpio`,
  счётчики ошибок UART, `diag` и супервизор зависаний. 0.2.0 зависал на
  `h2 boot`: консоль вызывала `uart_flush_input`, который ждёт RX-мьютекс
  драйвера UART, а поток чтения с приоритетом 20 снова захватывал этот
  мьютекс сразу после освобождения (мьютекс FreeRTOS не передаётся
  ждущей задаче с меньшим приоритетом), и консоль голодала. Супервизор 0.2.1
  это поймал (`console loop stalled`, консоль заблокирована в команде); в 0.2.2
  сброс входа делает сам поток чтения по запросу. **0.2.2** (`7797265d…`)
  стоит на плате, прошит без кнопок.
- **0.2.3** (не прошит): мост стал ещё и библиотекой, чтобы `tbr-hub`
  запускал его как режим по умолчанию; точка расширения консоли и
  переключатель «мост включён» для CDC 0 (в `tbr-bridge` всегда включён).
  Поведение не изменилось.
- **0.2.4** (ещё не прошит): исправление «5 с тишины после открытия порта
  моста» (zigbee-rs Z14). При включённом управлении потоком и DTR поток
  чтения UART повторял запись в CDC 0, пока хост не освободит FIFO
  передачи, и до переоткрытия порта не читал UART. Теперь он ждёт без
  продвижения не больше 200 мс, затем очищает FIFO передачи, считает
  зависание и продолжает; фронт DTR (порт открыт или закрыт) тоже очищает
  FIFO. `info` показывает оба счётчика (`stalls`, `DTR flushes`).
- **0.2.5** (релиз хаба 0.3.0): ни код моста, ни используемые им части
  `hub-core` не менялись. Пересобранный с релизом, он отличается по байтам
  от файла 0.2.4 релиза хаба 0.2.0 (метаданные сборки, версии
  зависимостей), поэтому получает свою версию: одно имя — один образ.
- **0.2.6** (релиз хаба 0.4.0): esp-idf-svc закреплён на 0.53.0, как во
  всех крейтах прошивок; функциональных изменений нет. Образ больше не
  несёт времени сборки (`CONFIG_APP_COMPILE_TIME_DATE=n`; до 0.2.5 каждая
  релизная сборка записывала время своего коммита, и файл менялся с каждым
  релизом): две чистые сборки с разным `SOURCE_DATE_EPOCH` дали побайтно
  одинаковые образы и ELF, а `tools/release-images.py` отклоняет образ
  моста со временем сборки. Теперь версия моста меняется только вместе с
  его кодом.
- **0.2.7** (релиз хаба 0.4.2): ни код моста, ни используемые им части
  `hub-core` (разводка платы, линии сброса) не менялись. В `hub-core`
  появились модули, которые мост не линкует (обновление через загрузчик
  Gecko), её необязательная зависимость ZRHP перешла на zigbee-rs
  `cb9b5c0e`, и пересобранный образ отличается от 0.2.6 раскладкой кода (тот
  же размер), поэтому получает свою версию: одно имя — один образ. Версия
  моста меняется вместе с его кодом или кодом его зависимостей.

## Этап 1: ZRHP-хост (`hub-ncp`, `hubctl`, `tbr-hub`)

Одно ядро хоста в двух местах: на macOS с настоящим NCP через мост
(быстрый цикл разработки) и на S3, который говорит с UART1 напрямую.

```text
 hubctl (macOS)  ── serial ── tbr-bridge CDC 0 ── UART ──┐
                                                         ├── H2: ZRHP NCP
 tbr-hub (S3, hub mode) ── UART1 921 600 RTS/CTS ────────┘
      both: hub-ncp = driver (zigbee-zrhp Link) + lifecycle (Hub) + store
```

### `crates/hub-ncp`

| Часть | Что делает |
|---|---|
| `transport` | `PortRx` (поток чтения) / `PortTx` (драйвер: запись, скорость линии, RTS/CTS; `line_rate` для темпа канала: скорость UART, в том числе за мостом USB; 0 на собственном USB NCP), `NcpControl` (EN/BOOT), канал в памяти |
| `driver` | Один поток владеет `zigbee_zrhp::link::Link<8, 8>` (встроенный профиль: окно приёма 8, кредит LOG 0, BULK 2; кредиты возвращаются при доставке). Когда сессия установлена, он выдаёт кредит LOG 2, и журнал NCP попадает в журнал хаба (`network/ncp_log`; кроме проверки бэкенда при загрузке, которая оставляет загрузочные записи NCP бэкенду). На `EVT_NCP_READY` он сам отвечает `SYS_NEGOTIATE` + `SYS_GET_INFO` (второй `SYS_NEGOTIATE` ставит бит 4 `host_caps`, `EVT_CHILD_POLL`, если первый ответ показал бит 25 возможностей NCP) и затем сообщает о сессии. Запросы **придерживаются**, пока жизненный цикл не восстановил NCP (не дольше бюджета восстановления 20 с). При потере сессии уже отправленные запросы становятся «под вопросом»: тот же cookie NCP (`PEER_RESYNC`) ⇒ повтор с тем же TID и флагом `RETRY` (отвечает кэш повторов NCP), новый cookie ⇒ `LINK_RESET` (доставка неизвестна, спец. 6.5). Двухфазные команды ждут своего завершающего события (`EVT_APS_DATA_CONFIRM`, `EVT_NETWORK_STATE`). Без сессии драйвер перебирает 921 600 + RTS/CTS → 460 800 без управления потоком; на UART канал держит темп по скорости линии (ACK-first ZRHP, нижняя граница RTO) |
| `lifecycle` (`Hub`) | Бесшовное восстановление в каждой сессии: несовпадение управления потоком UART (NCP без RTS/CTS ⇒ хост выключает своё), идентичность хранилища (`ncp_ieee`), cookie NCP, `table_epoch`, размер флеша NCP (`SYS_GET_INFO.flash_size`, решение N4: по нему выбирается размер слота H2 — 1,875 МиБ на 4 МБ, 896 КиБ на 2 МБ, — и слишком большие образы отклоняются ещё до `FW_BEGIN`); владение сетью (сеть NCP принимается в пустое хранилище, чужая сеть не трогается, потерянная — сообщается); `NWK_INIT` с полами из журнала контрольных точек (`последняя + 9 × fc_stride`); повтор хост-эндпоинтов и остатка открытого присоединения; `TBL_SYNC`; проверка прошивки NCP. Операции: `form` (PAN ID, EPID и ключ выбирает и сохраняет хаб, затем `NWK_FORM`), `permit_join`, `add_endpoint`, `send_aps`, `fw_update`, `fw_confirm`, `reset_ncp` (программный / EN), `enter_rom_loader`. Обслуживание (`netops`): `energy_scan`, `change_channel` (хранилище следует за новым каналом и update ID), `set_tx_power` (сохраняется и повторяется при каждом восстановлении), `diag_counters`, `ncp_status`, таблицы соседей/маршрутов/детей координатора (все страницы), `backup_export` / `backup_restore` (потоки записей ZRHP, спецификация 9; восстановленная сеть принимается во владение, её счётчики становятся полами), `leave_reset` |
| `inventory` | Устройства, которые NCP уже знает: `TBL_READ` таблицы `DEVICE`, `DIAG_GET_CHILDREN` и `DIAG_GET_NEIGHBORS` (постранично; бывшие дети пропускаются; `UNSUPPORTED_COMMAND` допускается и сообщается), объединённые по IEEE с записями устройств хранилища, без самого координатора |
| `fw` | `FW_BEGIN` → `FW_WRITE` (две в полёте, синхронизация по `next_offset`) → `FW_FINISH` → `FW_ACTIVATE`, прямо из источника (файл, загрузка); S3 образов NCP не хранит. Следующая сессия подтверждает собственный пробный образ хаба командой `FW_CONFIRM` после восстановления сети или сообщает об откате загрузчиком H2. Пробные образы, активированные не этим хабом, не подтверждаются (ими может владеть другой хост) |
| `store` | Журнал хранилища хоста (спец. 3.4/8.8): кольцо 32 × 4 КиБ, записи `len, type, commit, payload, CRC-32C`, фиксация сбросом байта commit после контрольного чтения; снимок в двух поколениях + дельты, уплотнение при заполнении больше половины кольца. Хранит идентичность хранилища, свою сеть (с ключом), журнал контрольных точек FC (сохраняется каждая 4-я), реестр устройств, ожидающее обновление NCP и хост-эндпоинты. Носители: раздел `hubdata`, файл, RAM |
| `sim` | Симулированный NCP (настоящий линк на стороне NCP, сценарный набор команд с A/B-слотами, пробной загрузкой и откатом, энергосканированием, сменой канала, мощностью передатчика, таблицами и счётчиками DIAG, экспортом/восстановлением бэкапа, удалёнными роутерами, отвечающими на Mgmt_Lqi/Mgmt_Rtg; любую команду можно сделать `UNSUPPORTED_COMMAND`) для тестов и `hubctl --sim` |

Этап 1 выставляет `FC_CHECKPOINTS | RETRY_CACHE`, но не `HOST_TABLES`
(таблицы на стороне хоста и ключи связи — этап 2): на `TBL_LOOKUP` хаб
отвечает `NOT_FOUND`, на `TBL_WRITEBACK` — `STORAGE_ERROR`.

### `tbr-hub` (S3)

| Режим | Что работает |
|---|---|
| **мост** (по умолчанию; ключа в NVS нет) | `tbr-bridge` (0.2.7) без изменений: та же USB-идентичность и порты, мост на CDC 0, консоль на CDC 1 |
| **хаб** | `hub-ncp` на UART1 (921 600 + RTS/CTS, ISR в IRAM, кольцо приёма 16 КиБ), EN/BOOT H2 на GPIO7/8; CDC 0 не используется; консоль на CDC 1 с командами `hub …`; команды моста, трогающие UART или EN/BOOT H2, отклоняются. H2, не ответивший за 10 с после старта хаба (оставленный в ROM-загрузчике прерванной прошивкой), получает один импульс EN при отпущенном BOOT, с записью в журнал; никогда, если он ответил, после `hub rom` или при активации нового образа NCP. Позже сторожевой таймер NCP сбрасывает H2, который перестал отвечать (device-support 14.6) |

Новые команды консоли: `mode`, `mode bridge|hub` (сохраняется в NVS
`hub/mode`, перезагрузка), `mode hub once` (одна загрузка в режиме хаба,
любой следующий сброс возвращает сохранённый режим), `hub [status]`,
`hub echo [n]`, `hub form [channel]`, `hub permit <s>`, `hub fw slots`,
`hub fw confirm`, `hub ncp reset [hard]`, `hub crash` (намеренная паника),
`hub rom` (ручное восстановление
NCP: перезагрузка в мост с H2 в ROM-загрузчике, дальше esptool на CDC 0 с
образом от оператора). Восстановление USB (`s3 usj`, «касание» 1200 бод,
таймаут энумерации, безопасный режим после сбоя) — от моста, в обоих режимах;
сохранённый хаб после сбоя перезапускается и уходит в безопасный режим только
при циклических сбоях. Вернуться к мосту: `mode bridge` в консоли (CDC 1)
или `s3 usj` и перепрошивка.

Хранилище хоста использует раздел `hubdata`, если он есть в таблице
(`firmware/hub/partitions-4mb.csv`, `partitions-8mb.csv`; разметки 4 МБ /
8 МБ выше), и проверяет, что таблица помещается в обнаруженный флеш; со
штатной таблицей платы hwlab оно работает в RAM. Прошивка новой таблицы
разделов — отдельный явный шаг.

### `hubctl` (компьютер)

```sh
cargo run -p hubctl -- --sim status                     # simulated NCP
cargo run -p hubctl -- --sim form --channel <11-26>
hubctl --serial /dev/cu.usbmodem<MAC>1 --read-only status   # real NCP, observe only
hubctl --serial … --store hubdata.bin form --channel <11-26>      # store in a file
hubctl --serial … fw-update ncp.bin --version 0x00010100           # stream, trial boot, confirm
hubctl --serial … soak 60                                          # echoes across NCP resets
hubctl --serial /dev/ttyACM0 --baud 1000000 soak 60 --echo-size 64 --echo-depth 8   # larger frames, 8 echoes batched
```

`--read-only` не отправляет ничего, что меняет NCP: только рукопожатие,
согласование и запросы на чтение (без `NWK_INIT`, `TBL_SYNC` и повтора
настроек). Мост следует скорости хоста и сам делает RTS/CTS в сторону H2.

### Сборка

```sh
cargo test                                        # host: hub-core, hub-ncp (11 tests), hubctl
. ~/export-esp.sh && cd firmware/hub && cargo build --release
cd ../.. && MAX_APP_BYTES=3014656 tools/make-app-image.sh release target/tbr-hub-app.bin tbr-hub
```

CI собирает обе прошивки и проверяет `tbr-hub` на слоты приложения (3 МиБ
продукт, 2 944 КиБ разработка).

### Размеры (release, Xtensa Rust 1.90.0.0, ESP-IDF v5.5.1)

| Образ | Образ приложения |
|---|---:|
| `tbr-bridge` 0.2.4 | 456 256 Б |
| `tbr-hub` 0.1.0, только ядро ZRHP-хоста (`--no-default-features`) | 664 560 Б |

(С этапа 2 — fat LTO с opt-level `z`; до этого 501 744 Б и 738 416 Б. Сборка
с приложением — в разделе «Этап 2».)

В `ota_0` штатной таблицы (1,6 МБ) помещается любой из них.

### Статус этапа 1

- Тесты на хосте (`hub-ncp` против симулированного NCP через общий линк):
  согласование и `SYS_GET_INFO`; создание сети с параметрами хоста,
  перезагрузка NCP с запросом, придержанным на её время, `NWK_INIT` с полами
  из записанной контрольной точки, повтор эндпоинтов; `RETRY` после resync;
  `LINK_RESET` после перезапуска; APS-данные с подтверждением; `FW_*` в
  слот, пробная загрузка, `FW_CONFIRM`; сообщение об откате обновления;
  хранилище переживает перезапуск хаба; уплотнение журнала, обрывы питания
  на каждом 7-м записанном байте и порванная запись.
- Железо, 2026-11-20, `hubctl --read-only` на macOS через мост 0.2.2 к
  общему NCP на H2 (только короткие проверки): сессия на 921 600 за ~15 мс,
  `SYS_NEGOTIATE`/`SYS_GET_INFO` (прошивка 0.1.0, флеш 4 МБ, RTS/CTS), сеть
  поднята, слоты (0: 0x00010000 работает, 1:
  0x00010001 неактивен), счётчики кадров; 200 `SYS_ECHO`, в среднем 11,4 мс,
  худшее 15 мс, без повторов (ACK от NCP приходит через ~7 мс после запроса
  через USB-мост; ядро хоста добавляет < 1 мс, 0,7 мс с симулированным NCP).
- Железо, 2026-11-20 (плата передана для прогонов хаба; H2 — master-образ
  NCP для BR, сеть создана, присоединён тестовый датчик C6):
  - `hubctl` с хранилищем на macOS через мост: сеть NCP принята; прогон
    600 с с тремя сбросами H2 по EN из консоли моста показал, что NCP после
    перезагрузки сообщает сеть **созданной, но не запущенной**
    (`network_state` 1), а `NWK_GET_INFO` до `NWK_INIT` не знает PAN/EPID;
    хаб принимал её за чужую сеть и оставлял лежать. Исправлено: такая сеть
    сначала запускается (`NWK_INIT` с полами), потом сравнивается. После
    исправления: 330 с с тремя сбросами по EN, 28 856 эхо, 0 ошибок, 3 эхо
    прерваны сбросами (исход неизвестен, как в спецификации), каждое
    восстановление ~200 мс с `NWK_INIT` от полов хранилища; `reset`
    (SYS_RESET) и `reset --hard` (EN) восстановились < 1 с; полы счётчиков
    кадров только растут. ~3 000 плохих кадров за прогон — загрузочный лог
    H2 на чужой скорости во время сбросов (без сбросов — 2).
  - Разрешение присоединения (30 с) и прослушивание: отчёты C6 о
    температуре и влажности каждые 10–60 с. `hubctl serve` с настоящим NCP:
    WebSocket API работает, но движок не знает устройств: устройства,
    присоединившиеся до того, как хаб принял сеть, пока не импортируются из
    таблиц NCP (пробел).
  - `FW_*` с конвертом, подписанным ECDSA P-256 (сборка BR master 33cdace,
    726 200 Б, ~30,8 с на 921 600): записан в слот 1, пробная загрузка,
    оставлен без подтверждения (`--hold-trial`), сброс → H2 откатился на
    слот 0, сеть и счётчики сохранены; второй прогон с `FW_CONFIRM` → слот 1
    подтверждён и переживает сброс. Исправлено: откат определяется по слоту и
    версии (NCP сообщает хеш записанного ESP-образа, а не конверта), а
    `Hub::shutdown` дожидается начатой записи в хранилище. Бэкап H2 перед
    обновлением: `esp32h2-br-flash-…-40f581eccab2`.
  - `tbr-hub` 0.1.0 только с ядром (521 632 Б) в `ota_0` штатной таблицы S3
    (бэкап и запись через hwlab, сброс по RTS): загружается в режиме моста
    (мост для Mac работает как раньше); `mode hub once`: сессия ZRHP на
    921 600 с RTS/CTS, сеть принята (хранилище хоста в RAM: в штатной
    таблице нет `hubdata`), 200 эхо в среднем 11,3 мс / худшее 15 мс (как
    через мост: доминирует задержка ACK у NCP), `hub ncp reset`
    восстановился; `s3 reset` → снова режим моста.
- На железе ещё не проверялись: создание сети хабом, присоединения через
  движок, сборка с приложением на S3 (нужна разработческая таблица 4 МБ).

## Этап 2: приложение на ядре хоста (`hub-app`, ветка `stage2`)

Движок устройств (`hub-devices`) работает на ядре ZRHP-хоста (`hub-ncp`):

| Часть | Что делает |
|---|---|
| `convert` | События ZRHP → входы движка (APS-индикации с IEEE источника и группой, принятые присоединения, `EVT_GP_*` вместе с записями sink после ввода и удалёнными таблицами sink/трансляций); APS/GP-запросы движка → протокол (`APS_DATA_REQUEST`, `GP_*` 0x0A01–0x0A0D) |
| `transport` | `ZigbeeTransport` движка поверх `hub_ncp`: APS-данные без блокировки (`Client::start`, придерживаются на время восстановления NCP, исходы считаются), GP/группы/удаление/permit join — вызовами и только при готовой сессии |
| `registry` | Реестр устройств в журнале хранилища хоста (device-support 16.1): `dev/<id>` — сжатый JSON `DeviceSnapshot` (идентичность, отпечаток, дескрипторы, поддержка атрибутов и значения, которые читает разрешение, фрагмент самоописания как zdef CBOR, настройки пользователя и переопределения сущностей, хэш и результаты настройки, запись GP sink), `udef/<id>` — пользовательские определения. Запись при изменении устройства (объединение за 2 с) и проходом раз в 30 с; одинаковые значения не пишутся, а в снимке нет измеренных значений, поэтому отчёты флеш не трогают. Значения больше 2000 Б журнал хранит частями и применяет только целиком |
| `laststate` | Последние известные значения (`st/<id>`: состояния сущностей, `last_seen`, LQI, RSSI; 0,2–0,5 КБ на устройство): устройство пишется не чаще раза в 15 мин, если изменились его состояния, раз в 6 ч, если изменились только диагностические значения, и всё сразу при чистой перезагрузке или остановке; при запуске восстанавливается с `attributes.restored: true` до следующего отчёта (веб-интерфейс показывает их бледными, HA получает атрибут) |
| `app` | Один поток: движок, сессии `ApiServer` (любой `SessionSink`), реестр, тик 1 с; один раз регистрирует эндпоинт хаба 1 (профиль HA; `hub-ncp` повторяет его при каждом восстановлении) и IEEE координатора; встроенный каталог — примеры определений, пока не установлен банк (хранилище и сервис каталога — `catalog`); раз в сессию NCP импортирует устройства, которые знает NCP, но не движок (присоединились до того, как хаб принял сеть), и опрашивает их; после старта один раз читает ещё неизвестные состояния восстановленных устройств (`refresh_unknown`; спящее устройство получает чтения сразу после своего следующего кадра), так как в снимках нет измеренных значений, а устройство может слать отчёты только при изменении (датчик C6: температура — только при изменении на 0,5 °C или раз в 15 мин) |
| `catalog` | Доверенные ключи каталога определений: **слот 0** = `keys/zdef-catalog-ed25519.pub.pem` (`ff931767…63c6a2`, kid `66f64ac1cbfc9e27`), **слот 1** зарезервирован под смену ключа (преемник добавляется в релиз прошивки, каталог подписывается им, слот 0 выводится позже); `verify_manifest` / `verify_bank` (COSE_Sign1 Ed25519, `zdef`); хранилище в `hubdata` (`store`: слоты банков A/B, запись активного банка, манифест; `local`: загруженные определения; `data`: раздел, отображённый в память) и сервис (`service`: загрузка частями манифеста, банков, веб-инструментов и шардов, что клиентам скачать, API `catalog/*`); `web`: веб-инструменты на `/zdefc/` |
| `admin` | Обслуживание сети и хаба (API 1.2, device-support 14.6): энергосканирование с рекомендацией канала в стороне от собственного канала Wi-Fi хаба, смена канала, мощность передатчика, диагностика NCP, карта сети, экспорт/восстановление Open Coordinator Backup, сброс + формирование сети; через платформу — учётные данные Wi-Fi, смена API-токена, перезагрузка, режим загрузки, сведения о системе и хвост журнала. Работа с NCP идёт в фоновых потоках задач по двум полосам, по одной задаче в каждой (тяжёлая: сканирования, карта, смена канала, бэкап/восстановление/сброс; лёгкая: диагностика, мощность; иначе `busy`), так что поток приложения продолжает обслуживание |
| `jobs` | Доска задач: запущенные задачи по полосам, прогресс (оценка по времени, измеренные проходы, необязательное `EVT_SCAN_PROGRESS` от NCP), отмена, последний результат каждого вида для клиентов, подключившихся позже |
| `ocb` | `zigpy/open-coordinator-backup` v1 ⇄ потоки записей ZRHP (порядок байтов и особенности Z2M/zigpy из ZRHP 9.1); экспорт пишется сразу текстом, без дерева JSON (ради RAM) |
| `topology` | Карта сети: `DIAG_GET_NEIGHBORS`/`ROUTES`/`CHILDREN` координатора, затем Mgmt_Lqi_req/Mgmt_Rtg_req к каждому найденному роутеру, в ширину; к ней добавляется пассивная карта |
| `paths` | Пассивная карта сети ([docs/network-map.md](docs/network-map.ru.md)): путь каждого устройства к координатору по Route Record и последнему переходу его кадров, без эфирного времени; ограничена (`Resources::passive_paths`), только в RAM, устаревает через 24 ч |
| `automations` | Локальные автоматизации (API 1.3, device-support 14.8): правила из триггеров (состояние сущности равно/не равно/выше/ниже/изменилось (на значение)/получено (каждый отчёт, для кнопок, повторяющих значение), события сущностей, в том числе пультов и команд GP, доступность устройства, расписание cron, старт хаба), условий (состояние, окно местного времени, день недели, and/or/not) и действий (команда сущности, любой разрешённый запрос API для групп/сцен, задержка, уведомление, включить/выключить правило) в потоке приложения, sans-IO через `World`; всё ограничено (правила, запуски, трассы, запуски в минуту), петли самозапуска останавливаются по причинной цепочке; задержки по монотонным часам, расписания ждут синхронизированных настенных часов; правила в журнале как `auto/<id>` (компактный JSON, формат `v` 1 или 2 для `reported` и `changed` на значение) |
| `platform` | `Platform` (что приложению нужно от S3 или компьютера) и `LogRing` (кольцо последних строк журнала фиксированного размера) |

В `hub-devices` добавлены `persist` (`snapshot_device` / `restore_device`) и
`ApiServer::pump_events`; в `hub-ncp` — записи ключ/значение, PTA
`coex_enable` вслед за состоянием Wi-Fi (решение N7, повторяется при
восстановлении), `group_membership`, `remove_device`, `permit_join_on`. Все
крейты zigbee-rs закреплены на одной ревизии (master `25de86d3`, тег ncp-v0.1.5).

**Компьютер.** `hubctl --serial … --store hubdata.bin serve [--listen
127.0.0.1:8099] [--token T] [--hubdata FILE]` запускает приложение с WebSocket JSON API
(`ws://…/`) и хранилищем каталога в образе `hubdata` на 1 МиБ (в ОЗУ без
`--hubdata`); `hubctl catalog-push URL --token T [--from URL | --dir
DIR]` загружает подписанный каталог в хаб; `hubctl ws-call URL --token T JSON…` — минимальный клиент;
`hubctl catalog-verify FILE…` проверяет банки каталога и `manifest.cose`
ключами прошивки. Везде работает `--sim`.

**S3.** `tbr-hub` (режим хаба) запускает приложение,
WebSocket API на `ws://<ip>/api` (esp_http_server, сессия на сокет,
рассылка через detached sender) после сохранения учётных данных Wi-Fi
(консоль `wifi set <ssid> <пароль>`, `wifi`, `token`, `catalog`) и тот же
API строками JSON на CDC 0, пока хост держит порт открытым (тестовый путь
без сети).
`hub/info` возвращает имя хаба, версию API, возможности, текущий `seq`,
число устройств и сущностей, а после подъёма сессии NCP — `coordinator_ieee`,
`ncp_board` и `ncp_product` (уникальный ID для интеграции Home Assistant).
S3 реализует сторону хаба в API обслуживания (1.2,
`firmware/hub/src/platform.rs`): `hub/wifi/set` сохраняет учётные данные в
NVS, и станция сразу переподключается с ними или запускается, если хаб
загрузился без них (консольная `wifi set` в режиме хаба делает то же);
`hub/token/rotate` сохраняет новый токен в NVS; `hub/reboot`;
`hub/mode/set`; `hub/system` (свободная внутренняя куча, её минимум и
наибольший блок, время работы, SSID/IP/RSSI/канал Wi-Fi, причина и вид сброса);
`hub/logs` из кольца в 3 КиБ RAM со строками журнала Rust до уровня Info
(Warn в образе, собранном с фичей `log-warn`; C-журналы ESP-IDF туда не
попадают), с местным временем, когда SNTP установил часы и применён
часовой пояс, иначе со временем работы (`+S.mmm`). **Время:** SNTP (`esp_sntp`, по умолчанию `pool.ntp.org`, до
трёх серверов) запускается с первым подключением Wi-Fi; S3 сохраняет часы
при программной перезагрузке, поэтому после первой синхронизации время
известно уже при загрузке (`source` `rtc`). Часы движка остаются
монотонными для его таймеров; времена в API (`time`, `last_seen`, события)
становятся Unix-временем через смещение, как только время известно
(`time_synced`, `time_utc`). Конечная точка хаба обслуживает кластер ZCL
Time (0x000A: Time, TimeStatus Master|Synchronized|MasterZoneDst, TimeZone,
DstStart/End/Shift, StandardTime, LocalTime, LastSetTime) для термостатов и
часов, а запросы времени устройств Tuya (EF00 0x24) получают местное время
заданного пояса. **Отчёты о сбоях** (API 1.7,
[`docs/crash-reports.md`](docs/crash-reports.ru.md)): сбой оставляет отчёт
с упавшей прошивкой (версия, коммит, SHA-256 ELF), загрузкой, в которой
случился сбой, причиной, backtrace, журналом перед сбоем и, на S3, её
core dump (`hub/crash*`; Settings › Diagnostics › Crashes); в каждом
релизе есть ELF, которые их расшифровывают. Рекомендация канала по
энергосканированию обходит канал точки доступа. Задачи обслуживания
выполняются в одном долгоживущем рабочем потоке со стеком 12 КиБ, который
запускается вместе с приложением; задача, начатая, пока идёт другая
(чтение диагностики во время сканирования), получает свой поток, и только
если во внутренней куче есть блок под его стек и ещё 16 КиБ (иначе `busy`,
«low memory»). Раньше каждая задача получала новый поток: после 10 ч работы
на плате hwlab было свободно 51 КБ, но ни одного блока в 12 КиБ, и все
задачи падали с `job thread: Not enough space (os error 12)`, а каждый поток
к тому же оставлял около 300 Б. С рабочим потоком (hwlab, 2026-11-22) куча
не убывает при повторных задачах; задачи используют не больше 4 КиБ стека
(максимум пишется в журнал после каждой задачи); пятипроходное
сканирование при двух сессиях, читающих диагностику, проходит, лишние
чтения получают отказ «low memory». Сохранённые результаты задач занимают
не больше 8 КБ. На плате hwlab (2026-11-21) работают
`hub/system`, `hub/logs`, `hub/reboot`, карта сети (C6 как ребёнок
координатора), бэкап и смена канала на другой и обратно (около 9 с каждая, C6
перешёл следом в течение минуты); `hub/wifi/set` и `hub/mode/set` на общей
плате не проверялись. Первый вызов `network/diagnostics` там исчерпал кучу
(минимум свободной памяти 12,7 КБ, затем abort и перезагрузка: результат
строился деревом serde_json, около 0,7 КБ на объект счётчика); теперь
результаты обслуживания пишутся текстом прямо в кадр ответа с
выделением памяти, которое может не удаться (`no_space` вместо abort). После
исправления: 46 счётчиков в кадре 4 КБ за 170 мс, минимум свободной кучи
27,5 КБ, 22 КБ при сканировании карты из веб-интерфейса и трёх сессиях.

**Каталог определений.** Хаб хранит подписанный каталог
`faronov/zigbee-rs-definitions` в `hubdata` в одном из двух режимов (API
1.11, device-support 9.6): `full` (весь каталог банком: по умолчанию на S3
с 8 МБ, Dongle Max и хабе для Linux) или `on demand` (только определения
имеющихся устройств: без PSRAM, и единственный режим на S3 с 4 МБ и в
lite-редакции). Образы с TLS (S3 с 8 МБ, Dongle Max, хаб для Linux) сами
скачивают и обновляют его, с закреплёнными корневыми сертификатами; для
остальных релиз зеркалируется на GitHub Pages
(`faronov.github.io/zigbee-rs-definitions/latest/`), а клиенты с выходом в
интернет — веб-интерфейс, интеграция Home Assistant, `hubctl
catalog-push` — скачивают файлы и загружают их в хаб частями с
продолжением после обрыва (`catalog/upload_chunk` + `catalog/commit`, цели
`manifest`, `bank`, `web`, `shard`; интеграция Home Assistant делает это в
фоне для хабов без TLS). Хаб пишет каждую загрузку потоком во
флеш (в ОЗУ — один фрагмент), проверяет её на месте (подпись Ed25519 COSE
манифеста встроенным ключом и его версия; SHA-256 из манифеста для
остальных файлов; банк — ещё и своей подписью и хешем тела, а его
определения — когда их загружает поиск) и атомарно переключает банки A/B (`hub_core::layout::HubdataMap`,
device-support 9 и 16). `catalog/status` подсказывает клиентам, что
скачать: `wants` (более новый банк под размер слота, веб-инструменты) и
`missing` (устройства, разрешённые только в generic, с шардами их ключей;
событие `definition_needed`). Шарды проверяются по установленному
манифесту, поэтому веб-интерфейс ставит более новый манифест зеркала (и
банк и веб-инструменты, которые он затем просит) до загрузки шардов — для
«Find definition», «Fetch», а при включённом `auto_update` — для
`definition_needed` и при открытии вкладки Catalog — и ещё раз после шарда,
отклонённого как несовпадающий, повторяя шарды один раз; более старый или
тот же манифест не загружается, прерванная установка банка или
веб-инструментов установленного релиза продолжается с места обрыва, а
занятому хабу — одна повторная попытка через 30 с. Поиск читает банк через отображение флеша в
память: банки формата 2 (по умолчанию в zdefc с 2026-11-21) держат во
флеше даже таблицу строк, так что поиск выделяет только распаковщик, буфер
блока на 4 КиБ и декодированных кандидатов (медиана 7,3 КБ, 33,7 КБ для
самого большого из 2 289 определений). Проверено на хосте от начала до
конца (все цели загрузки, прерванная и продолженная загрузка, перезапуск,
защита от отката, повреждённый банк; `hubctl catalog-push` установил
настоящий подписанный `catalog-2026.11.21` на симулированный хаб). На
плате BR (S3 без PSRAM, 2026-11-21) `hubctl catalog-push` установил тот же
релиз частями по 4 КиБ (банк 218 КБ примерно за 10 с, фиксация 0,6 с;
минимум свободной кучи 24 КБ при работающих Wi-Fi, NCP и подключённом
устройстве); манифест и банк переживают перезагрузку, `definitions/get`
читает банк на месте. На железе ещё не проверены загрузка веб-инструментов
и устройство, определённое по банку. Цена на S3: образ приложения
+119,5 КБ (проверка Ed25519/COSE ~32 КБ, чтение банка ~15 КБ, хранилище и
сервис загрузки ~50 КБ), статическая ОЗУ +32 Б.

**Веб-интерфейс.** `http://<ip>/` отдаёт статическую страницу
(`crates/hub-web/web/index.html`: HTML, CSS и JS, без фреймворков и CDN),
которая говорит только с WebSocket API на `/api`: сеть (состояние, PAN ID,
канал, расширенный PAN ID, прошивка NCP, IEEE и линк), разрешение
присоединения с обратным отсчётом, компактные карточки устройств (картинка,
имя, доступность; сразу под заголовком, на одном месте во всех карточках и в
порядке страницы устройства, — батарея, точка сигнала и LQI, RSSI, когда
последний раз виден, питание; затем основные датчики, элементы управления и
события — последнее действие пульта и когда — с живыми состояниями; подписка на
`devices`, `entities` и `network`; у каждой сущности, здесь и на странице
устройства, значок её вида, как в Home Assistant и во фронтенде Zigbee2MQTT:
Material Design Icons, встроенный SVG цвета текста, по классу устройства,
иначе по ключу, единице и платформе, а для открытой двери, открытого замка,
тревоги, разряженной батареи и включённого света — по состоянию) и по клику
на карточку — страница
устройства `#/device/<id>` (модель, IEEE, NWK, LQI/RSSI, когда последний раз
виден, питание, определение — модель и источник, «partial», если каталог
перевёл его не полностью, — все сущности под заголовками разделов: датчики,
управление, события, настройки, диагностика; переименование, повторный опрос, поиск определения,
привязки, отчёты по каждому атрибуту (min и max в секундах, изменение — в
единицах сущности), диагностика — что сообщило устройство (Basic:
производитель, model ID, версии приложения, стека и железа, SW build ID,
date code, версия ZCL, питание; логический тип, endpoints и кластеры) и что
из этого сделал хаб (определение и его слои, определения каталога, которые
эта прошивка не может выполнить, неизвестные атрибуты, Tuya DP) с JSON
`devices/diagnostics`, записи, сущностей и состояний, который можно
скопировать или скачать, — и удаление с подтверждением (устройство
просят покинуть сеть и удаляют, когда оно подтвердит; пока ждём —
«removing…» с отменой, без ответа — «remove failed» с принудительным
удалением); «назад»
возвращает к списку на прежнее место), управление выключателями и светом
(вкл/выкл, яркость), числами, списками выбора и кнопками, состояние
соединения с автоматическим переподключением; мобильная вёрстка,
светлая/тёмная тема по
`prefers-color-scheme`. Страница разбита на вкладки (`#/devices`, …) —
в боковой панели на экранах от 900 px и в меню на более узких (кнопка ☰
с названием открытой вкладки открывает его поверх страницы):
каждый `<div class="tab" data-tab="id" data-title="…">` в `<main>`
становится вкладкой в порядке документа, а `onTab[id]` вызывается при её
показе, так что новая функция добавляет свою вкладку, не трогая остальные.
Каждая страница — ссылка на hash-маршрут: `#/<вкладка>` (также
`#/automations`, а `#/definitions`, `#/converters` и `#/conv` из 0.5
открывают Catalog), страница устройства `#/device/<id>`
(и `#device/<id>` из 0.4.3), группы — `#/group/<id>`; любой другой
показывает Devices. Боковая панель, карточки и имена устройств, группы,
устройства Green Power, цели привязок, имена устройств в журнале сети и
на карте и стрелки «назад» открываются в новой вкладке по
Ctrl/Cmd/Shift, средней кнопке или «Открыть в новой вкладке» — та
попадает на свою страницу, как только подключится (после запроса токена,
если он нужен); обычный клик остаётся на странице (`hashchange`), «Назад»
и «Вперёд» работают. Каждая вкладка — своя сессия WebSocket: хаб (с PSRAM)
обслуживает 7 соединений — вкладки, Home Assistant, hubctl, загрузки
страницы — и для нового закрывает давно не использованное, поэтому
вкладка, закрытая дважды за минуту (и сразу переподключившаяся между
этим, и ни одна сессия с тех пор не продержалась 30 с), сообщает, что,
возможно, открыто слишком много вкладок или клиентов хаба или связь
слабая (хаб закрывает и клиента, не успевающего за его очередями), и
переподключается раз в минуту (кнопка — сразу), а не закрывает тут же
следующую, пока соединение не продержится 30 с.
Редко нужные вкладки — Converters, Catalog, консоль ZCL и Updates — и
редко нужные части других — мастер миграции в Settings, Diagnostics на
странице устройства — это модули (`crates/hub-web/web/ui/<name>.html`: разметка вкладки, затем её
скрипт; `data-mod` вкладки), которые страница загружает при первом открытии
вкладки или когда модуль ей нужен: Find definition на странице устройства и
событие `definition_needed` при включённой загрузке для новых устройств
загружают код Catalog. Они приходят с хаба (`/ui/<build>/<name>.js`, никогда
не из интернета) как обычные скрипты в области видимости страницы и только
её собственной сборки: хэш сборки есть в пути (кэшируется навсегда,
`immutable`) и в первой строке модуля, которую страница проверяет перед
запуском, так что страница, оставшаяся открытой при обновлении прошивки, один
раз перезагружается, а не смешивает сборки (неизвестный путь — 404). В образе
без функции модуля нет ни модуля, ни его вкладки.
Вкладка **Green Power** (`#/gp`) открывает и закрывает окно GP-commissioning
(длительность, прокси, выход после первого сопряжения) с обратным отсчётом,
показывает GPD в двустороннем commissioning, последние отказы с причиной и
GP-устройства (ID, тип, уровень безопасности, счётчик кадров, режим sink,
значок `unsecured`, удаление с уведомлением прокси или без), управляет
GP-привязками (создание, правка, удаление, проверка; опрос цели; исполнитель
auto, device или hub; состояние по каждой цели) и уровнем безопасности и
режимом связи sink (подписка на `gp`); для неё в API 1.2 добавлены
`gp/commissioning/status` и `gp/config/get`.
Вкладка **ZCL** (`#/zcl`) — консоль для написания и отладки определений:
для устройства, конечной точки и кластера (или любого ID кластера) с
необязательным кодом производителя она читает и пишет атрибуты (тип — из
чтения, из применённого определения или вручную), настраивает и читает
репортинг, обнаруживает атрибуты и принимаемые/отправляемые команды и
отправляет любую кластерную или общую команду с hex-нагрузкой; ответы
показываются в разобранном виде. Живой поток кадров (подписка `frames`,
фильтр по кластеру) и просмотр датапоинтов Tuya EF00 (DP, тип, значение;
отправка DP) следуют за выбранным устройством; прочитанные атрибуты и
увиденные DP копируются как фрагменты определения (device-support 14.7). В
стандартных образах (фича `advanced`: 8 МБ и шлюз) это инструмент
разработчика: вкладка появляется с **режимом разработчика** (Settings › Hub;
`hub/developer/set`, хранится в хабе, `developer_mode` в `hub/info`, событие
`hub_updated` сообщает другим открытым страницам), и хаб отдаёт её модуль
только тогда (иначе 403, `Cache-Control: no-cache`, чтобы браузер спрашивал
снова). Режим разработчика только показывает вкладку и отдаёт её модуль: API
консоли (`zcl/*`, `tuya/send`, тема `frames`) доступен по токену API,
который и так даёт полный доступ (его могут использовать сервисы Home
Assistant). **Редакция для разработчиков** («devtools»: cargo-фича `dev`,
образы `tbr-hub-<ver>-8mb-devtools[-opi]` и devtools-образ Dongle-M; `edition`
`devtools` в `hub/info`, иначе `standard`; остальные инструменты
разработчика появятся позже) имеет её всегда, без переключателя; в образах
4 МБ инструментов разработчика нет.

Вкладка **Groups** (`#/groups`) создаёт, переименовывает и удаляет
Zigbee-группы, добавляет и убирает конечные точки-участники (ZCL Groups, с
состоянием: pending, ok, failed или ожидание пробуждения спящего
устройства), переключает световую сущность или выключатель группы (одна
групповая рассылка на команду), сохраняет текущее состояние участников как
сцену, вызывает, перезаписывает и удаляет сцены и идентифицирует группу; на
странице каждого устройства есть раздел **Bindings**: таблица привязок
устройства (чтение через Mgmt_Bind_req), ожидающие запросы и
привязка/отвязка кластеров исходной конечной точки (пресеты пульт → лампа:
On/Off, Level, Color) к конечной точке устройства или к группе (подписка на
`groups`, device-support 14.9).
Токен API страница спрашивает один раз (консоль
`token`; ссылка с `#token=…` тоже сохраняет его) и хранит в браузере.
`build.rs` при сборке построчно минифицирует страницу (отступы, пустые
строки и строки-комментарии `//` в скрипте и стилях; `src/minify.rs`
отказывается от конструкций, которые не может сохранить без изменений),
и так же модули, сжимает каждый файл gzip (детерминированно, на чистом Rust,
без node) и вычисляет сильные ETag и хэш сборки (в каждом варианте образа
страница после gzip не больше 46 КиБ, `hub_web::PAGE_BUDGET`, каждый модуль
не больше своей записи `MODULE_BUDGETS`, а страница со всеми модулями — не
больше `TOTAL_BUDGET`, 62 КиБ, в редакции для разработчиков
`DEV_TOTAL_BUDGET`, 76 КиБ; это проверяют тесты крейта, которые также
запускают все модули в Node в одной области видимости со страницей); хаб
отвечает `Content-Encoding: gzip`, `Cache-Control: no-cache` для страницы и
`304` при совпадающем `If-None-Match`. `hubctl serve` отдаёт ту же страницу
на `/` и её модули (WebSocket — на `/api`; `--features dev` собирает
редакцию для разработчиков, devtools), так что интерфейс можно попробовать на компьютере, в том числе с
`--sim`. В API 1.1 добавлено то, что понадобилось странице: `network/info`,
тема `network` (`permit_join`, `network_state`), поле `time` в нём для
относительного времени и `nwk` в записях устройств (device-support 14.2);
заголовок и сведения о хабе (IEEE координатора, версия API, счётчики)
берутся из `hub/info`.

**API обслуживания (1.2).** Настройки и обслуживание сети через тот же
WebSocket (device-support 14.6): `network/energy_scan` (энергия по каналам,
каналы под собственным каналом Wi-Fi хаба помечены, рекомендация),
`network/active_scan` (сети Zigbee вокруг: PAN ID, EPID, LQI, открыто ли
присоединение; сканирования и карта идут фоновыми задачами: запрос сразу
отвечает ID задачи, прогресс и результаты приходят событиями,
`network/jobs` перечисляет запущенные, `network/job/cancel` их
останавливает), `network/change_channel`, `network/set_tx_power` (повторяется после каждого
перезапуска NCP), `network/diagnostics` (состояние NCP вместе с PTA,
счётчики DIAG, счётчики кадров, счётчики линка на стороне хоста),
`network/topology` (карта из таблиц координатора и Mgmt_Lqi/Mgmt_Rtg по
эфиру), `network/paths` (пассивная карта: путь каждого устройства по
трафику, без эфирного времени; [docs/network-map.md](docs/network-map.ru.md)),
`network/health` и `devices/health` (почасовые LQI/RSSI каждого
устройства, смены маршрута, повторные подключения и неудачные доставки,
флаг слабой связи, оценка с причинами, а вне образа 4 МБ — счётчики,
таблицы и энергосканирования NCP; вкладка Health веб-интерфейса;
[docs/network-health.md](docs/network-health.ru.md)), `network/backup` / `network/backup/last` / `network/restore` (Open
ZigBee Coordinator Backup в том виде, как его пишут zigpy/ZHA и Z2M;
восстановление пачками устройств на чистый NCP), `network/reset` (подтверждение
`RESET`: автоматический бэкап, выход из сети, формирование с выбранными
каналом/каналами, PAN ID, EPID, мощностью) и сам хаб: `hub/system`,
`hub/logs`, `hub/wifi/set`, `hub/token/rotate`, `hub/reboot`,
`hub/mode/set`, `hub/time` / `hub/time/set` (часовой пояс строкой POSIX TZ
с необязательным именем IANA, серверы SNTP; веб-страница выбирает зону IANA
и преобразует её в браузере), `hub/developer/set` (режим разработчика: инструменты
разработчика веб-интерфейса, образы с консолью advanced; событие
`hub_updated`). `hubctl serve` реализует сторону хаба для компьютера
(учётные данные и токен в памяти, собственный хвост журнала;
`--wifi-channel N` для рекомендации канала); `hubctl --sim --sim-demo serve`
формирует сеть на симулированном NCP с тремя роутерами, отвечающими на
Mgmt_Lqi/Mgmt_Rtg, а `--sim-unsupported 0x0106,0x0108` изображает образ NCP
без энергосканирования и управления мощностью. В веб-интерфейсе есть вкладка **Map** (SVG,
который рисует сама страница: координатор в центре, кольца по числу хопов,
конечные устройства рядом с родителем, связи окрашены по LQI, таблица с
лучшим LQI каждого узла) и вкладка **Settings** (сведения о сети, смена
канала, мощность передатчика с применённым и запрошенным значением,
диапазоном чипа и подсказкой о нормах, сканирование каналов: загрузка в %
по каналам за 1–10 проходов с индикатором хода (проход k из N, прошло,
осталось) и кнопкой Stop, средняя или пиковая, отмечены канал Wi-Fi хаба
и любые каналы, которые укажет пользователь, рекомендация с объяснением и
сети Zigbee, услышанные на каждом канале, скачивание бэкапа, последний автоматический
бэкап, восстановление из файла пачками устройств, форма новой сети, требующая ввести
`RESET`, сведения о хабе, Wi-Fi, смена токена, перезагрузка, режим моста,
диагностика NCP и хвост журнала); элементы, которых нет у хаба или его NCP,
скрыты (`maintenance` в `hub/info`); пока идёт сканирование, страницей
можно пользоваться, а страница, открытая в это время, подхватывает его ход. Страница вместе с остальными вкладками
(включая Green Power) занимает 21,9 КБ после минификации и gzip (23,3 КБ без
минификации).

**Автоматизации (API 1.3).** Правила, которые выполняет сам хаб, без Home
Assistant и интернета (device-support 14.8): `automations/list`, `get`,
`validate`, `create`, `update`, `delete`, `enable`, `disable`, `run`
(тестовый запуск) и `traces` (последние 20 запусков: триггер, проверенные
условия, результат каждого действия, в том числе пришедший позже), события
в теме `automations`, `automations` в `hub/info`. Правило — триггеры →
условия → действия (пример: движение после 18:00 → свет включить, 90 с,
выключить; `mode` single или restart; `max_per_min`). Запуски
детерминированы и ограничены: 64 правила, по 16 действий, 16 запусков в
ожидании задержки, ограничение частоты на правило, а правило, которое
запустило бы само себя (напрямую или через другие правила, в пределах 10 с
после своей команды), останавливается как петля. Задержки идут по
монотонным часам; триггеры `time` (cron) и условия времени/дня недели ждут
синхронизации настенных часов (список это сообщает: `time_synced`,
`suspended`). Правила журналируются в `hubdata` и восстанавливаются при
старте; триггеры `start` срабатывают, когда поднята сессия с NCP. В
веб-интерфейсе есть вкладка **Automations** (правила с переключателем,
кнопками Run и Edit, форма со строкой на каждый триггер, условие и
действие — триггеры по состоянию (изменилось, получено, сравнение),
событию, доступности, времени и старту хаба; условия по состоянию, времени
и дню недели; команды с параметром, ожидание, уведомления, включение и
выключение правил, — в которую Edit загружает правило как есть (элемент,
для которого в форме нет строки, например условие `and`/`or` или действие
`request`, остаётся как есть и правится в JSON всего правила под формой),
история запусков с трассой каждого); интеграция Home Assistant показывает каждое правило
переключателем (включено) и кнопкой Run на устройстве хаба.
`hubctl --sim --sim-devices serve` добавляет две имитируемые розетки On/Off
и датчик температуры (симулятор устройств движка отвечает на опрос, чтения
и команды), чтобы попробовать их на компьютере;
`tools/hubctl/tests/automations_e2e.rs` проверяет через него цепочку
правил, петлю, задержку и жёсткий перезапуск. Цена на S3: образ приложения +62,5 КБ (2 568 464 → 2 630 992 Б: код +55,5 КБ, данные
только для чтения +7,0 КБ, из них веб-страница +2,7 КБ, теперь 25,5 КБ в
gzip), статическая ОЗУ не растёт; куча — около 1,2 КБ на правило и столько
же на трассу с ожидающим запуском (без правил — ничего); хаб, у которого
свободно меньше 48 КиБ кучи данных, новых правил не принимает.

**ОЗУ.** До hub 0.1.3 S3 на плате hwlab работал **без PSRAM** (в её модуле
N4R8 есть 8 МБ octal PSRAM, но сборки поддерживали только quad), поэтому
приложение жило в ~295 КБ внутренней кучи. При первом запуске на железе
(2026-11-20, разработческая таблица 4 МБ) память кончилась меньше чем за
секунду: компрессор deflate реестра (~250 КБ) и декодированный каталог
примеров (~90 КБ). Теперь реестр хранит обычный JSON (сжатые значения
прежних сборок читаются), каталог примеров грузится только при наличии
PSRAM, у потока приложения 40 КиБ стека, кольца UART в режиме хаба — 4/2
КиБ. В режиме хаба после импорта и опроса датчика C6: свободно ~106 КБ
внутренней кучи (минимум 103 КБ), Wi-Fi ещё не запущен. Поддержка PSRAM
включена (`CONFIG_SPIRAM`, при отсутствии игнорируется). Режим PSRAM
ESP-IDF задаёт при сборке, поэтому с 0.1.4 у каждой разметки два образа:
quad (`…-app.bin`: N4R2/N8R2, S3FH4R2 или без PSRAM) и octal
(`…-opi-app.bin`: N4R8/N8R8/N16R8, лабораторная плата); веб-прошивальщик
выбирает по встроенной PSRAM чипа, при ошибке плата просто работает без
PSRAM. В 0.1.3 плате *с* PSRAM не хватало внутренней памяти (N4R2: 4 КБ
свободно через минуту после загрузки, все служебные запросы отклонялись):
`malloc` держит запросы меньше `CONFIG_SPIRAM_MALLOC_ALWAYSINTERNAL` во
внутренней памяти, а данные хаба — множество мелких выделений Rust, при
этом 2 МБ PSRAM оставались пустыми. С 0.1.4 выделения Rust идут в PSRAM
(`firmware/espapp/src/alloc.rs`; C-выделения больше 1 КиБ и буферы Wi-Fi/lwIP
тоже; стеки потоков остаются во внутренней памяти).
В PSRAM инструкция S32C1I, на которой стоит каждое атомарное
чтение-изменение-запись, не атомарна между двумя ядрами (ESP-IDF собирает
свой C-код без неё, `CONFIG_STDATOMIC_S32C1I_SPIRAM_WORKAROUND`). Код Rust
использовал её для каждого счётчика `Arc`, слота канала и лениво созданного
`Mutex` в этой куче; гонки между ядрами там портят память, что сходится со
сбоями после 40–80 `network/diagnostics` подряд (обнулённый `Sender`
канала, неудачные разблокировки мьютекса, ошибки кэша и MMU). Теперь хаб
собирается с `-C target-feature=-s32c1i` (`firmware/hub/.cargo/config.toml`):
атомики Rust вызывают функции ESP-IDF `__atomic_*`, которые берут блокировку
для адресов в PSRAM (+2,6 КБ образа, +1 КБ IRAM). `hub atomics` в консоли
считает потерянные обновления при сложениях с обоих ядер. Оборудование
(2026-11-24, лабораторная плата Thread BR, ESP32-S3 N4R8 с 8 МБ octal PSRAM,
разметка 4 МБ dev, образ af13d65 с исправлением): 1 000 вызовов
`network/diagnostics` подряд по WebSocket и USB без сбоя, тогда как образ
0.2.0 падал после 40–80; `hub atomics` на той же плате: `AtomicU32` Rust в
PSRAM — 200 000 из 200 000 инкрементов, голый цикл S32C1I в PSRAM потерял
15 562 из 200 000 (в другом прогоне 3 268), во внутренней RAM — ни одного.
Замер на ESP32-S3
SuperMini (S3FH4R2, 2 МБ quad) в режиме хаба без NCP, Wi-Fi включён: 0.1.3 —
8,4 КБ свободной внутренней памяти; 0.1.4 — 120 КБ (минимум 119 КБ при
установке всего каталога), занято 160 КБ PSRAM. На случай следующего сбоя `info` показывает стадию запуска
предыдущей загрузки, свободную кучу по стадиям, последний снимок стеков и
кучи, последнее сообщение паники Rust и причину сброса (RTC-память; логи
режима хаба идут в UART0, который хост лаборатории не видит); `hub stacks`
показывает текущую картину. В 0.1.9 главная задача завершается после старта
(её стек 8 КиБ возвращается в кучу), а lwIP собран без IPv6: +13 КБ
внутренней кучи. Замер на лабораторной плате (2026-11-23, Wi-Fi, два
устройства, одна сессия API): сборка octal — 117,8 → 131,0 КБ свободно
(минимум 113,0 → 125,9 КБ, наибольший блок 45 → 55 КБ); сборка quad на той же
плате, то есть без PSRAM, — 23,5 → 36,5 КБ свободно после загрузки (минимум
17,3 → 30,0 КБ). Без PSRAM поиск в каталоге (`definitions/list` с запросом)
в 0.1.8 приводил к неудачному выделению 10,5 КБ и перезапуску; 0.1.9 на него
отвечает (минимум 5 КБ свободно во время поиска, включая резервную копию и
сканирование энергии).

С Wi-Fi (2026-11-21): с настройками Wi-Fi по умолчанию оставалось 14–22 КБ
внутренней кучи, поэтому сборка хаба использует меньше буферов Wi-Fi
(4 статических RX, 8 динамических RX/TX, без A-MPDU) и держит код Wi-Fi,
FreeRTOS и кучи во флеше (`firmware/hub/sdkconfig.defaults`): с Wi-Fi,
HTTP-сервером и сессией WebSocket свободно **~65 КБ (минимум 57 КБ)**.
`ws://<ip>/api` с Mac: `devices/list` (C6), `entities/states` с живыми
температурой и влажностью, `network/permit_join` — всё отвечает. Найдено
по пути: первое подключение WebSocket вешало приложение — оно отправляло
кадр `auth_required` через detached sender esp_http_server (которому нужен
поток сервера), пока этот поток ждал в обработчике ответа приложения;
теперь `App::connect` вообще не ждёт поток приложения (номер сессии берётся
из общего счётчика), так как любая блокирующая отправка приложения
(события, пинги keepalive) может встретить поток сервера в обработчике;
сессии закрытых соединений снимаются по кадру Close, когда отправитель
сообщает о закрытом сокете, или когда не проходит пинг WebSocket раз в
30 с. Точка `/api` регистрируется прямыми вызовами esp_http_server
(`firmware/espapp/src/ws.rs`) с передачей управляющих кадров обработчику: с
`ws_handler` из esp-idf-svc (0.53) esp_http_server не дочитывает кадр PONG
от клиента, следующий кадр разбирается с его середины: esp-idf-svc паникует
на зарезервированном опкоде, либо соединение рвётся — клиент, отвечающий на
пинг хаба (браузер, интеграция HA), мог уронить хаб. Энергосбережение модема
Wi-Fi (по умолчанию в ESP-IDF) выключено: хаб питается от сети, а с ним кадры
к хабу ждали следующего маяка DTIM — пинг с Mac в среднем 91 мс (максимум
334 мс), `hub/info` туда-обратно: медиана 144 мс, p90 456 мс; с
`WIFI_PS_NONE` пинг в среднем 23 мс (максимум 90 мс), `hub/info`: медиана
68 мс, p90 134 мс. Кадры API ставятся в очередь потоку сервера без ожидания
(клиент, переставший читать, задерживал всех остальных на 1–2 с; теперь его
соединение закрывается, если он отстал на 32 кадра или отправка блокируется
дольше 2 с), сокеты WebSocket — с `TCP_NODELAY`, а ответы страницы закрывают
свой сокет (простаивающие keep-alive-сокеты браузера заставляли сервер на
пределе — теперь 7 сокетов — вытеснять давно не использованный сокет, то
есть WebSocket Home Assistant). После этого: ping/pong WebSocket — медиана
27 мс, `hub/info` — медиана 57 мс, p90 73 мс (собственный Wi-Fi Mac: ~17 мс
до точки доступа). PTA: образ NCP на H2 его не реализует (нет возможности
`PTA_COEX`), поэтому `coex_enable` не отправляется; Wi-Fi и Zigbee
были на непересекающихся каналах. На macOS защита локальной сети может не
пускать неподписанный `hubctl` к адресам LAN («No route to host», хотя
`curl` работает): разрешите его в Системных настройках или пробросьте через
`nc` на localhost.

**Записанные размеры релиза 0.2.0.** Приложение рассчитано на разметку 8 МБ (слоты 3 МиБ; образы с
мостом MQTT, фича `mqtt`) и разработческую разметку 4 МБ (2 944 КиБ; без
него). `tools/build-hub-firmware.sh` собирает все четыре образа (quad и
octal PSRAM).

| Сборка (hub 0.2.0) | Образ приложения | Слот 3 МиБ | Слот разработки 2 944 КиБ |
|---|---:|---:|---:|
| Образ 8 МБ: `tbr-hub --features mqtt` (octal: +1 168 Б) | 2 858 192 Б | 91 % | — |
| Образ разработки 4 МБ: `tbr-hub` (приложение, по умолчанию; octal: +1 184 Б) | 2 618 688 Б | — | 87 % |
| `tbr-hub --no-default-features` (только ядро ZRHP-хоста) | 543 168 Б | 17 % | 18 % |

По сравнению с 0.1.10 (2 488 544 Б) образ 4 МБ вырос на 130 КБ: около
179 КБ на время, последние значения, консоль ZCL, автоматизации и группы,
минус 49 КБ «тихих» assert ESP-IDF; мост MQTT с esp-mqtt добавляет 240 КБ в
образах 8 МБ.

`tools/size-report.py` раскладывает ELF по владельцам. Сборка с приложением:
код Rust 1,49 МБ (`hub-devices` 432 КБ, `core` 232 КБ, `alloc` 151 КБ, `std`
148 КБ, `zdef` 113 КБ, `hub-app` 108 КБ, `hub-ncp` 93 КБ, serde и
`serde_json` 76 КБ, `ed25519-compact` 17 КБ), C 0,61 МБ (библиотеки Wi-Fi
175 КБ, mbedTLS 56 КБ, `wpa_supplicant` 54 КБ, lwIP 51 КБ, newlib 29 КБ,
httpd с парсером 22 КБ, TinyUSB 13 КБ) и 0,43 МБ констант и пулов литералов
без символа (в основном строки и таблицы Rust). Крупнейшие отдельные части —
тела потоков (101 КБ), разбор запросов API (serde, внутренне помеченный enum:
66 КБ), `ApiServer::dispatch` (53 КБ) и 11 копий стабильной сортировки std
(45 КБ, большей частью из `collect()` в `BTreeMap`/`BTreeSet`).

Сделано по размеру: fat LTO с opt-level `z` (обе прошивки; `s` на 81 КБ
больше), std без символизации бэктрейсов (−138 КБ, сообщения паники
остаются), более компактный `zdef` (zdef-size), а в 0.1.9 — семейство printf
из ROM (newlib «nano», −27 КБ; им пользуются только собственные строки
журнала ESP-IDF на UART0), lwIP без IPv6 (у хаба никогда не было IPv6-адреса;
−20 КБ) и минифицированная страница, вместе −55 КБ (было 2 568 416 Б); в
0.1.10 кодировщики `zdef` и отпечаток упорядочивают свои немногие ключи через
`zdef::small_sort` (стабильная сортировка вставками, тот же порядок) вместо
8 копий сортировки std (−25 КБ). Не
используются: `optimize_for_size` в std (−63 КБ кода сортировок, но его
стабильная сортировка встраивается в каждый вызывающий код с буфером 4 КиБ на
стеке: потоку приложения понадобилось на 13 КБ больше стека, и на железе два
старта завершились сбоем), `panic_immediate_abort` (~250 КБ, нет сообщений
паники) и `-Zlocation-detail=none` (−57 КБ, паника без файла и строки).
C-`assert` ESP-IDF «тихий» (`CONFIG_COMPILER_OPTIMIZATION_ASSERTIONS_SILENT`:
−49 КБ флеша, −5 КБ внутренней ОЗУ): сработавший вызывает abort на своём PC
без выражения и файла; бэктрейс на UART0 и core dump по-прежнему находят
место по ELF. Паники Rust сохраняют сообщения.

**Обход ошибки тулчейна.** Xtensa LLVM в Rust 1.90.0.0 падает при выборе
инструкций («Cannot select: i32 = Constant<5376>») на коде узлов btree
для карты слияния в `resolve` (листовые узлы по 5 376 Б); её значения
упакованы в `Box`.

**Тесты (хост).** `hub-app`: преобразование событий и режимов полезной
нагрузки GP-трансляций, сессия API с симулированным NCP (auth,
`devices/list`, подписка, присоединение доходит до движка, и его
Node_Desc_req уходит как `APS_DATA_REQUEST`), реестр переживает перезапуск
приложения (имя восстанавливается, удаление стирает запись), слоты ключей
каталога (слот 0 = закоммиченный PEM; чужой ключ отклоняется по kid).
`hub-devices`: снимок туда-обратно, измеренные значения не попадают,
восстановление самоописывающегося устройства без обмена. `hub-ncp`:
многочастные значения через уплотнение и оборванная запись.

## MQTT (совместимо с Zigbee2MQTT)

Хаб может публиковать свои устройства на MQTT-брокере **с топиками и
сообщениями Zigbee2MQTT**, поэтому с ним работают инструменты, сделанные
для Zigbee2MQTT: Node-RED (`node-red-contrib-zigbee2mqtt`), ioBroker,
openHAB, MQTT discovery Home Assistant, скрипты. `crates/hub-mqtt` —
клиент собственного WebSocket API хаба (сессия внутри процесса), поэтому
видит то же, что веб-интерфейс и интеграция HA.

- **Обычный MQTT 3.1.1 поверх TCP, без TLS** (транспорты SSL и WebSocket
  в esp-mqtt выключены при сборке; единственный TLS хаба — загрузка
  каталога): брокер в
  локальной сети (mosquitto, аддон HA …), по желанию с логином и паролем.
- **Настройки**: веб-интерфейс → Settings → MQTT или API
  (`mqtt/config/get`, `mqtt/config/set`, `mqtt/status`; device-support
  14.10); хранятся в NVS. Выключено, пока не включат. Хост и порт брокера,
  client ID (по умолчанию `zigbee-rs-hub-<6 hex IEEE координатора>`),
  логин/пароль, базовый топик (`zigbee2mqtt`), keepalive, discovery HA и
  его префикс (`homeassistant`), retain состояний/доступности, QoS.
- **Анонимно или с логином**: пустые поля логина и пароля — анонимное
  подключение (в CONNECT нет ни того, ни другого; пароль без логина не
  отправляется). Многие брокеры не пускают анонимных клиентов: Mosquitto
  2.x без `allow_anonymous true` и **аддон Mosquitto в Home Assistant
  всегда** — в его логе тогда `received null username or password for
  unpwd check` и `… disconnected: not authorised.` Для аддона создайте
  пользователя Home Assistant (Настройки → Люди → Пользователи; не
  `homeassistant` и не `addons`) или запись в `logins` аддона и введите
  его в хабе. `last_error` в `mqtt/status` объясняет причину:
  `connection refused: not authorized` (CONNACK 5), `connection refused:
  bad user name or password` (CONNACK 4), `the broker closed the
  connection after CONNECT (it may require a user name and password)`
  (закрыл без CONNACK); веб-интерфейс тогда показывает подсказку для
  анонимного клиента. Проверено на лабораторном S3 (main 21354727):
  анонимное подключение к аддону Home Assistant показывает `connection
  refused: not authorized`.
- **Топики**: `<base>/<friendly_name>` (состояние JSON, ключи — имена
  exposes Zigbee2MQTT: `temperature`, `humidity`, `battery`, `voltage` (мВ),
  `state` `ON`/`OFF`, `brightness` 0–254, `color_temp` (майред), `color`,
  `action`, `linkquality` …), `…/set` и `…/get` (также `…/set/<свойство>`
  и формы с endpoint вроде `state_l1` или `<имя>/l1/set`),
  `…/availability` (`{"state":"online"}`), `bridge/state` (retained, LWT
  `offline`), `bridge/info`, `bridge/devices` (с `definition` и `exposes`),
  `bridge/event` (подключение, интервью, уход), `bridge/logging`,
  `bridge/request/permit_join`, `…/device/rename`, `…/device/remove`,
  `…/health_check` с `bridge/response/…` и transaction ID. Группы — позже.
- **Friendly name** — имя устройства в хабе (с суффиксом, если два
  совпадают); переименование где угодно (MQTT, веб-интерфейс, HA) очищает
  старые retained-топики, как в Zigbee2MQTT.
- **Home Assistant**: используйте **либо** интеграцию хаба
  ([ha-zigbee-rs-hub](https://github.com/faronov/ha-zigbee-rs-hub)), **либо** MQTT discovery (включается
  явно), не оба сразу — каждый создаёт те же устройства. Discovery как у
  Zigbee2MQTT (`unique_id` `<ieee>_<object>_<base>`, доступность через
  `bridge/state` и топик устройства).
- **Надёжность**: переподключение с нарастающей паузой (1–60 с), после
  переподключения или перезапуска HA (`homeassistant/status`) всё
  публикуется заново, исходящие сообщения формируются по мере отправки в
  очередь с ограничением в байтах (12 КБ без PSRAM), `bridge/devices` без
  exposes сверх 16 КБ на платах без PSRAM; на них мост запускается только
  при свободной внутренней куче не меньше 64 КБ (до тех пор состояние
  `low_memory` в `mqtt/status`).
- **Компьютер**: `hubctl --sim --sim-z2m-devices serve --mqtt HOST[:PORT]
  [--mqtt-discovery] [--mqtt-base T] [--mqtt-user U --mqtt-password P]
  [--mqtt-settings FILE]` запускает мост с четырьмя симулированными
  устройствами; `hubctl mqtt-broker` — маленький брокер для тестов (не для
  эксплуатации).
- **Прошивка**: MQTT входит в образы **4 МБ и 8 МБ** (cargo-фича `mqtt`,
  `tools/build-hub-firmware.sh`); манифест перечисляет фичи каждого образа.
  Без фичи API отвечает на `mqtt/*` ошибкой `unsupported`. В релизе 0.2.0
  MQTT был только на 8 МБ. `mqtt` — esp-mqtt из ESP-IDF; `mqtt-lite`
  (опция, не входит в стандартные образы) — собственный MQTT-клиент моста на
  сокетах lwIP (esp-mqtt тянет esp-tls и слой TLS mbedtls даже для
  обычного TCP; −62 КБ). Размер: +240 КБ (мост ~180 КБ, esp-mqtt с
  esp-tls/mbedtls ~62 КБ). Статическая
  RAM +1,5 КБ. Во время работы, только когда включено: поток моста (стек
  16 КБ), задача esp-mqtt (стек 5 КБ) с 2 КБ буферов и до 8 КБ outbox для
  QoS 1, очередь (≤ 12 КБ без PSRAM), модель устройств (3,4 КБ на
  устройство, измерено на 64-битном компьютере,
  `crates/hub-mqtt/tests/heap.rs`; на S3 меньше) и ненадолго снимок API,
  который мост разбирает по одной записи.

## Обновление прошивок устройств (Zigbee OTA)

[docs/ota.md](docs/ota.ru.md), API — раздел 14.11 device-support: хаб —
OTA-сервер (кластер 0x0019) своей сети и сам ничего не скачивает. Два
источника образов: **потоковая отдача**: подключённый клиент — Home
Assistant (предпочтительно), вкладка браузера (**Updates** в сборке без
хранилища, «не закрывайте вкладку»), `hubctl ota-stream` — предлагает
файл, который держит у себя, и отвечает на `ota/block_needed` сообщением
`ota/block_data`; хаб держит окно 4 КиБ на поток (не больше 4 потоков с
PSRAM, `Resources::ota_streams`), пока кусок в пути, отвечает устройству
WAIT_FOR_DATA и аккуратно завершает передачу, если клиент пропал
(устройство повторит позже). **Хранилище образов** (фича `ota-store`: S3
на 8 МБ, GW90-TI и ZBBridge-PR2 на 16 МБ, Dongle Max, Linux): загрузки
(веб-интерфейс, Home Assistant, `hubctl ota-upload`; с докачкой, `replace`
в begin, проверка по флешу: заголовок, подэлементы, SHA-256) пишутся в
собственную область флеша (1 МиБ в `hubdata` на S3 с 8 МБ, 6 272 КиБ на
таблицах 16 МБ, 1 МиБ в `files` на Dongle Max), переживают обновления хаба
и перепроверяются при загрузке. **Zigbee OTA есть во всех образах** (фича
`ota`, её включает `ota-store`): образы 4 МБ (после 0.5.0) раздают только
потоковые образы; до 0.5.0 сервера в них не было (`ota/*` отвечал
`unsupported`; сохранённый старым образом эндпоинт регистрируется заново
при старте). Индекс Koenkk/zigbee-OTA скачивает Home Assistant (у
веб-страницы поиска по индексу нет; бюджет страницы 36 КиБ gzip, модуля
Updates — 3 КиБ). Для каждого устройства: политика `manual` (по
умолчанию), `auto` (окно расписания) или `off` (никогда: `ota/start`
отклоняется, идущая задача прерывается; решено); Image Notify (спящим —
через очередь); блоки min(устройство, 48 Б, `max_asdu` NCP − 17); запросы
страниц — по одному блоку за раз (не больше 128, решено; в общей очереди
темпа с другими устройствами); темп; не больше 2 загрузок одновременно;
отмена (прерванный или не одобренный Upgrade End получает ABORT, а не
«ставь сейчас»); события прогресса; продолжение после перезапуска хаба.
Home Assistant: сущность `update` на устройство (загрузка в хранилище или
поток). Тесты на хосте: симулированный OTA-клиент за симулированным NCP,
Home Assistant сквозняком с `hubctl --sim --sim-ota`. Железо (octal-плата
4 МБ, лабораторная сборка этой ветки 6efb7ab с `ota`): C6 на zigbee-rs
обновлён потоком дважды, с уходом клиента и перезапуском хаба посреди
загрузки, без паник, внутренняя куча ровная (результаты в
[docs/ota.md](docs/ota.ru.md#результаты-на-оборудовании)); ещё не на
железе: хранилище на 8 МБ. Образ приложения относительно main (3c777d2,
quad PSRAM, CI): 8 МБ (`mqtt,advanced,ota-store`) 2 933 504 Б,
+131 232 Б, 93,3 % слота 3 МиБ; 4 МБ (`mqtt`, без Zigbee OTA)
2 785 520 Б, +3 632 Б (общая обвязка во всех образах: кластеры приложения
и их исходы, события сериализуются один раз), 92,4 % слота 2 944 КиБ;
статическая RAM не растёт. Устройства zigbee-rs объявляют код
производителя OTA 0x6D6B (устройствам на старой прошивке — один переходный
файл с 0x1234).

## Обновление хаба и его радио

Настройки › **Firmware** и **Zigbee radio firmware** в веб-интерфейсе или
любой клиент API (device-support 14.12): сущности обновления Home
Assistant, `hubctl`, скрипт. *Check for update* читает релизы в браузере
(зеркало на GitHub Pages); сам хаб ничего не скачивает.

- **Хаб (S3): его updater** ([docs/safeboot.md](docs/safeboot.ru.md)).
  Разметка safeboot держит небольшой updater в `factory` рядом с
  единственным слотом приложения хаба. *Update* с файлом или *Install*
  релиза: хаб перезагружается в updater (`firmware/safeboot`), который
  принимает файл по тому же адресу или сам скачивает подписанный релиз,
  проверяет его, записывает и загружает на пробу; страница следит за этим
  и возвращается. Новый образ подтверждает себя через минуту работы с
  доступным API; образ, который так и не подтвердился, возвращает updater,
  и тот переустанавливает последний рабочий релиз. Сеть, устройства и
  настройки сохраняются. Через curl: `firmware/safeboot {"for": "upload"}`,
  затем
  `curl --data-binary @app.bin -H "Authorization: Bearer $TOKEN" http://<hub>/upload`.
  По USB: веб-прошивальщик или `tools/safeboot-upload.py` на USB-консоли
  updater. Первая установка 0.5.0 — установка со стиранием (новая таблица
  разделов).
- **Lite-редакция (HMG-01 Plus, Zigbee Bridge Pro, AVATTO GW90-TI, eWeLink
  ZB-GW03; её updater работал на экземпляре Bridge Pro)** обновляется так
  же, через тот же updater, собранный для её классического ESP32 (по сборке
  на плату) ([docs/lite-edition.md](docs/lite-edition.ru.md#обновления)):
  Ethernet или Wi-Fi в updater, проба подтверждается, когда у интерфейса
  есть адрес и приложение отвечает.
- **NCP на H2 (`ncp/update/*`, обе разметки)**: файл приложения из релиза
  NCP zigbee-rs для этой платы (`zrhp-ncp-h2-br-<ver>-app.bin`; по желанию
  загрузчик, таблица разделов и otadata) хранится в RAM и проверяется
  (образ ESP32-H2; NCP zigbee-rs должен быть сборкой для платы Thread BR,
  не USB-сборкой H2 DevKit; прочее — только с `foreign`).
  `ncp/update/start` сохраняет сеть с ключами, паркует канал хаба,
  переводит H2 в ROM-загрузчик (EN/BOOT, GPIO7/8) и пишет по UART1 на
  460 800 бод: загрузчик и таблицу разделов — только если они отличаются
  от записанных на H2 (по MD5), приложение по 0x10000 и пустой otadata,
  каждый регион проверяется по MD5, три попытки. Сеть, ключи и
  идентичность в `zbnv` H2 сохраняются. Затем H2 загружает новую
  прошивку, хаб ждёт её сессию ZRHP (версия сверяется) и перезапускается.
  Сбой до записи оставляет старую прошивку; после — H2 остаётся в
  ROM-загрузчике: повторите start (файл ещё в RAM) или `ncp/update/reset`.
  Загрузка хаба сбрасывает и молчащий H2 (прошивка, прерванная потерей
  питания), после чего файл загружают и прошивают снова. Около полуминуты
  на приложение 740 КиБ.
- **Радио EmberZNet через их Gecko bootloader** (MG24 в Dongle Max,
  [docs/dongle-max.md](docs/dongle-max.ru.md); EFR32MG21 в ZB-GW03,
  [docs/zb-gw03.md](docs/zb-gw03.ru.md)): загруженный GBL или **онлайн**
  образ из закреплённого списка, вкомпилированного в хаб
  (`hub_core::gecko::pinned`: EmberZNet 7.4.5 от SONOFF для Dongle Max;
  7.4.5.0 от CoolKit для ZB-GW03 V1.4, 6.7.8 от Tasmota как образ для
  восстановления V1.2): браузер скачивает его, а хаб принимает только с
  закреплёнными размером и SHA-256. Сеть сначала сохраняется в бэкап и
  остаётся.
- **Радио TI через их ROM-загрузчик** (CC2652P/P7 lite-редакции,
  [docs/lite-edition.md](docs/lite-edition.ru.md)): `.hex` от Koenkk или
  `.bin` на весь флеш; отклоняется, если его CCFG называет другой пин
  загрузчика.

Карточка *Zigbee radio firmware* есть с момента старта хаба, в том числе
пока радио не даёт хабу сессию (прошивка, которую бэкенд отклоняет, радио,
оставшееся в загрузчике): тогда это путь наружу.

## Интеграция с Home Assistant

У пользовательской интеграции `zigbee_rs_hub` свой репозиторий —
**[faronov/ha-zigbee-rs-hub](https://github.com/faronov/ha-zigbee-rs-hub)**
(до версии 0.6.0 включительно она лежала здесь, в
`integrations/home-assistant`); устанавливается и обновляется через HACS:
HACS › ⋮ › *Custom repositories*, добавить
`https://github.com/faronov/ha-zigbee-rs-hub` с типом *Integration*, скачать
*zigbee-rs hub*, перезапустить Home Assistant, затем *Настройки › Устройства и
службы › Добавить интеграцию › zigbee-rs hub* (адрес, порт `80`, API-токен —
команда консоли хаба `token`). Скопированная вручную установка переходит на
HACS без потери записи интеграции (тот же домен). Версия интеграции для
каждого релиза хаба указана в его release notes; в README интеграции (на
английском) — таблица совместимости, установка и переход, тесты (сквозные —
против `hubctl --sim serve` из релиза хаба) и соответствие API.

Коротко: одно постоянное WebSocket-соединение с
`ws://<хаб>/api` (токен — команда консоли хаба `token`), устройство HA на
каждое Zigbee/GP-устройство, сущности из модели сущностей хаба (раздел 4
device-support) с живым состоянием, которое присылает хаб, команды через
`entities/command`, разрешение подключения (кнопка и сервис), удаление
устройств, диагностика. Хаб опознаётся по `hub/info` (`coordinator_ieee`,
добавлен для неё; минорное расширение API). Zigbee-группы хаба видны как
устройства со световой сущностью или выключателем группы, их сцены — как
сцены HA (device-support 14.9); удаление устройства группы в HA удаляет
группу.

Интеграция также клиент каталога: хаб сам ничего не скачивает, поэтому Home
Assistant берёт подписанные файлы релиза с зеркала, заданного на хабе
(`catalog/config` `base_url`, по умолчанию GitHub Pages), и загружает их
через API частями по 4 КиБ с продолжением после обрыва соединения. Сервис
`zigbee_rs_hub.update_catalog` (необязательные `config_entry_id`, `force`,
`base_url`) запускает это по требованию; иначе — раз в 24 ч (первый раз через
две минуты после настройки), насколько разрешают `auto_update` / `auto_fetch`
хаба, и по событиям `definition_needed`, если включён `auto_fetch`. Сенсор
**Версия каталога** показывает установленный банк.

## Лицензия

MIT OR Apache-2.0, как у zigbee-rs. Значки сущностей веб-интерфейса — контуры
из [Material Design Icons](https://pictogrammers.com/library/mdi/)
(Pictogrammers), лицензия Apache 2.0 (`LICENSE-APACHE`).
