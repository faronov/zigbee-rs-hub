[English](building.md) | **Русский**
<!-- source: building.md sha256:e3b0c44298fc -->

# Сборка и выпуск релизов
<!-- source: #building-and-releasing sha256:b5dd3236892c -->

Как собрать прошивки и инструменты для компьютера, какие cargo features
выбирают бэкенд координатора и как выпускается релиз. Устройство и
история проекта — в [Архитектуре](architecture.ru.md).

## Тулчейн
<!-- source: #toolchain sha256:5f15268a6122 -->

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

## Прошивка хаба (`tbr-hub`)
<!-- source: #the-hub-firmware-tbr-hub sha256:3376fa8b31cd -->

```sh
cargo test                                        # host: hub-core, hub-ncp (11 tests), hubctl
. ~/export-esp.sh && cd firmware/hub && cargo build --release
cd ../.. && MAX_APP_BYTES=3014656 tools/make-app-image.sh release target/tbr-hub-app.bin tbr-hub
```

CI собирает обе прошивки и проверяет `tbr-hub` на слоты приложения (3 МиБ
продукт, 2 944 КиБ разработка).

## Бэкенды координатора (cargo features)
<!-- source: #coordinator-backends-cargo-features sha256:5005d619aa78 -->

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
| `zrh-teth` (lite-редакция на 16 МБ с поддержкой PSRAM, LilyGO T-ETH-Lite ESP32; собирается в CI, не выпущен) | только `znp` (features шлюза `lite-znp`, `catalog-full`, `ota-store`, `examples`, `phy-rtl8201`) | приложение `zrh-gw90`, собранное с поддержкой PSRAM (атомики Rust без S32C1I), для координатора Z-Stack 3.x.0 на внешнем модуле CC2652, с PHY RTL8201 (`docs/lilygo-t-eth.md`); его updater — `zrh-safeboot` с `board-teth` |
| `zrh-tipoe` (lite-редакция, LilyGO T-Internet-POE; собирается в CI, не выпущен) | только `znp` (feature шлюза `lite-znp`, как у `zrh-lite-znp`) | приложение `zrh-lite-znp` на профиле T-Internet-POE (`docs/lilygo-t-eth.md`); его updater — `zrh-safeboot` с `board-tipoe` |
| `zrh-gw03` (lite-редакция с EZSP, eWeLink ZB-GW03) | только `ezsp` (feature шлюза `lite-ezsp` = `lite`, `ezsp-backend`, `gecko-stream`: hub-app `ezsp`, `ota`) | приложение хаба на NCP EmberZNet 6.7+ на EFR32MG21, подписанную прошивку которого он передаёт потоком через Gecko bootloader (`docs/zb-gw03.md`); без кода ZRHP (hub-ncp, zigbee-zrhp), ZNP, инструментов MG24 (`ncp`, `files`), ROM-загрузчика TI, MQTT, TLS и удалённого радио (CI проверяет символы) |
| `zrh-s3-mg21` (Egony S3-MG21) | только `ezsp` (feature шлюза `ezsp-backend`, `gecko-stream`, `hubdata`, `safeboot`, `ota`, `health-extras`, `mqtt-lite`, `examples`: hub-app `ezsp`, `ota`) | приложение хаба с PSRAM на ESP32-S3 платы (атомики Rust без S32C1I), на NCP EmberZNet на EFR32MG21 по UART1 с RTS/CTS, прошивку которого он передаёт потоком через Gecko bootloader (`docs/egony-s3-mg21.md`); таблица safeboot 4 МБ для S3, свой updater; без кода ZRHP (hub-ncp, zigbee-zrhp), ZNP, инструментов MG24, ROM-загрузчика TI, Ethernet, TLS и удалённого радио (CI проверяет символы) |
| `zrh-s3-mg21-usj` (Egony S3-MG21 на V5LAN rev1.1S) | как у `zrh-s3-mg21` | `zrh-s3-mg21`, собранный из `firmware/s3mg21-usj` с консолью ESP-IDF на USB-Serial-JTAG S3 (на rev1.1S нет CH340C); свой updater (`tools/build-hub-firmware.sh --layout safeboot-s3mg21-usj`); те же проверки символов |
| `zrh-mp10` (SONOFF Dongle-MP10) | только `znp` (feature шлюза `znp`, `ti-bsl`, `eth-ch390`, `hubdata`, `safeboot`, `catalog-fetch`, `ota-store`, `mqtt`, `advanced`, `health-extras`, `report`, `api-mdns`, `examples`: hub-app `znp`, `ota-store`, `advanced`) | приложение хаба с PSRAM на ESP32-S3 платы (атомики Rust без S32C1I), на координаторе Z-Stack ZNP на CC2674P10 по UART1, прошивку которого он передаёт потоком через ROM-загрузчик TI (карта памяти CC13x4/CC26x4), с Ethernet CH390 по SPI (`firmware/ch390`) и Wi-Fi (`docs/sonoff-dongle-mp10.md`); таблица safeboot 16 МБ для S3, свой updater; без кода ZRHP (hub-ncp, zigbee-zrhp), EZSP, инструментов MG24, области `files` и удалённого радио (CI проверяет символы) |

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

## Как выпустить релиз
<!-- source: #making-a-release sha256:53c7b32600cd -->

**Как выпустить релиз:** выставить версию в `firmware/hub/Cargo.toml` и
`CONFIG_APP_PROJECT_VER` (`firmware/hub/sdkconfig.defaults`) и ту же версию
в `firmware/donglem` (`zrh-donglem`: образы хаба одного релиза имеют его
версию), обновить `Cargo.lock` (`cargo update -p tbr-hub -p zrh-donglem`),
собрать раздел релиза в [CHANGELOG.md](../CHANGELOG.md) из фрагментов
журнала (`python3 tools/changelog.py build --version X.Y.Z`: записывает
`## X.Y.Z (дата)` с записями фрагментов и удаляет `changelog.d/*.md`;
`preview` сначала покажет его), сократить его примерно до 100 слов
([CONTRIBUTING.ru.md](../CONTRIBUTING.ru.md#журнал-изменений)),
закоммитить, затем `git tag hub-vX.Y.Z && git push origin hub-vX.Y.Z`. `hub-release.yml`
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
и `SHA256SUMS`. Описание релиза — раздел журнала изменений, как установить и
ссылка на все изменения; команды установки — в руководствах по платам. Обе разметки содержат MQTT; образы 8 МБ также включают расширенную
консоль и хранилище образов Zigbee OTA (`features` у каждой платы в
манифесте; `tools/build-hub-firmware.sh`). Суффикс (`hub-v0.2.0-rc.1`)
делает пре-релиз. Переменная репозитория `HUB_RELEASE_DONGLEM=false`
исключает файлы Dongle Max. Ночной запуск на `main`, pull request,
затрагивающий инструменты релиза или с меткой `release-dry-run`
([CI](ci.ru.md)), или `gh workflow run hub-release.yml --ref <ветка>`
(перед тегом на коммите, который ночной запуск ещё не собирал) запускают
тот же workflow вхолостую (ничего не публикуется; `dist/` и описание — артефакт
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

**Никакого CI веток между подписью и деплоем прошивальщика.** На своей
странице хаб предлагает релиз только когда он есть в списке прошивальщика, а
этот деплой ждёт раннер GitHub, как любая другая задача: hub-v0.7.7 появился
там на 42 минуты позже, за CI веток. До одобрения задачи `sign` дождаться
конца CI веток в обоих репозиториях или отменить его и ничего не пушить, пока в
<https://faronov.github.io/zigbee-rs/flasher/releases.json> не появится новый
тег. Это действует, пока не вышел релиз с #506: его страница спрашивает и
GitHub.

## Снимки экрана
<!-- source: #screenshots sha256:a9a6f429b9b5 -->

Снимки экрана в README и в `docs/images/ui/` показывают веб-интерфейс на
симулированном хабе. Их пересобирает `tools/screenshots.py` (демон Linux с `--radio sim`, демонстрационные имена,
вымышленные параметры сети; карточка Firmware и страница настройки получают
ответы хаба на ESP32-S3 от скрипта, потому что у демона Linux их нет).
