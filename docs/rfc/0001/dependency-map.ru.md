[English](dependency-map.md) | **Русский**
<!-- source: dependency-map.md sha256:e3b0c44298fc -->

# RFC 0001, приложение A: карта зависимостей параметров плат
<!-- source: #rfc-0001-appendix-a-board-parameter-dependency-map sha256:b352133928f1 -->

Ссылки указывают на `faronov/zigbee-rs-hub` на коммите `99fde27db0c7d1afd0376ecba0a6d27f9c5ea563`, если нет префикса:
- `zigbee-rs:` — `faronov/zigbee-rs` на `1700f4dc6ccc07bf893bab49594bd732c7a2f0b7`.
- `zrs-defs:` — `faronov/zigbee-rs-definitions` на `c8650976211c4cd08234d9be0523f6568ad2c65a`.

Эта карта — снимок базовой ревизии. С тех пор реестр (`boards/`,
`tools/boardc`) заменил часть этих копий; что уже вошло, перечислено в
[состоянии реализации](../0001-declarative-board-definitions.ru.md#состояние-реализации-2026-12-12)
RFC.

Каждая строка ниже — **Implemented** (описывает код на базовой ревизии),
если в последнем столбце не сказано иное. «Копии» — число независимых мест,
где один и тот же факт записан вручную. Место, выводящее факт из другого,
не считается.

## A.1 Факты об оборудовании
<!-- source: #a1-hardware-facts sha256:cb3ccff8fbcd -->

| Параметр | Источник (сегодняшний источник истины) | Потребители | Ручные копии |
|---|---|---|---|
| Возможности выводов чипа хоста (выход/только вход, подтяжки, strapping, выводы флеш-памяти, UART0) | `crates/hub-core/src/profile.rs:78-150` (ветви match `HostChip`) | `BoardProfile::check` (`profile.rs:1089-1142`), `straps` (`:1148`), `is_reserved` (`:1075-1084`) | 1 (только Rust; инструменты на Python прочитать не могут) |
| Выводы данных RMII ESP32 | `profile.rs` `RMII_DATA_PINS` | `check`; `firmware/gateway/src/eth.rs:37,48-49` и `firmware/safeboot/src/board/lite.rs:24,85` (типизированные `Gpio19..Gpio27`, этого требует esp-idf-hal) | 3 (две типизированные формы; это факт о чипе, допустимо) |
| CS встроенной PSRAM D0WDR2-V3 = GPIO16 | `profile.rs` `D0WDR2_V3_PSRAM_CS`, `PKG_ESP32_D0WDR2_V3` | `psram_cs_line` (`:1065`), `firmware/gateway/src/lines.rs:12-17,34-41` (управление при свободной шине флеш-памяти) | 1 |
| Выводы S3 Thread BR (UART 18/17, EN 7, BOOT 8, PTA, зарезервированные линии, W5500) | `crates/hub-core/src/board.rs:13-64` | `THREAD_BR` (`profile.rs:519-561`); **напрямую** `firmware/bridge/src/lib.rs:15-20`, `uart.rs:35-45`, `h2.rs:1-30`, `reserved.rs` | 1 в хабе; сторона NCP ещё раз в `zigbee-rs:boards/esp-thread-br-h2/src/lib.rs:10-24` |
| Выводы S3 ZBBridge-PR2 (UART 17/18, RTS 15, CTS 16, EN 7, BOOT 8, светодиоды 5/6, зуммер 14, I2C 2/3) | `board.rs:104-145` (`pr2`) | `ZBBRIDGE_PR2` (`profile.rs:841-886`); **напрямую** `firmware/bridge/src/uart.rs:41-45`, `firmware/hub/src/buzzer.rs:42` (`pr2::BUZZER`) | 1 в хабе; сторона NCP (H2 GPIO11/12) в `zigbee-rs:boards/esp-thread-br-h2/src/lib.rs:26-41` и `zigbee-rs:tools/ncp-release/boards.json:33-45` (текстом) |
| Кнопка настройки/привязки плат S3 | `firmware/hub/src/net.rs:64-66` (`const BUTTON = 0`) | Страница настройки и кнопка привязки хаба | 2: у профиля PR2 есть `button: GPIO0`, у профиля Thread BR нет. Хаб не читает ни один |
| Выводы остальных плат (Dongle-M, SLZB-06, HMG-01 Plus, ZBBridge-P, GW90-TI) | `profile.rs:564-838` (литералы структур со встроенными числами и комментариями) | `firmware/gateway` (`lib.rs:164-215`, `lines.rs`, `uart.rs`, `eth.rs`, `led.rs`), `firmware/safeboot/src/board/{lite,zbbp}.rs` | 1, плюс текст в `docs/*.md`. Сторона MG24 Dongle-M — в `zigbee-rs:boards/sonoff-dongle-m/src/lib.rs:11-20` |
| Скорости UART NCP (921 600 + управление потоком / 460 800 / ускорение до 2 Мбод) | `profile.rs` `NcpUart` для каждой платы; `board.rs:54-57,136-144` | `firmware/hub/src/board.rs:89-97`, UART шлюза | 2 в разных репозиториях: `zigbee-rs:products/esp32-zigbee-ncp/src/transport.rs:46-59` (умолчания NCP), плюс текст в `boards.json` |
| Разводка управления потоком для каждого образа NCP | хаб: `profile.rs` `rts/cts`; zigbee-rs: функции Cargo `rtscts-reserved-lines`, `zbbridge-pr2` (`zigbee-rs:products/esp32-zigbee-ncp/Cargo.toml:87-105`) | `hub-app/src/espncp.rs:68-97` (имена `Target.boards`, вкомпилированные в образы NCP) | 3 |
| Объём флеш-памяти | `profile.rs` `Memory.flash` | sdkconfig `CONFIG_ESPTOOLPY_FLASHSIZE_*`: `firmware/bridge/sdkconfig.defaults:2`, `donglem:9`, `gw90:12`, `hub/sdkconfig.pr2:11`, `lite:8`, `slzb06:8`, `safeboot:7`. А также `tools/release-images.py` `*_HEADER` (`:253,298,321`) и `LAYOUTS[].flash_size` (`:103,120,145`), аргументы `FLASH_SIZE=` в `ci.yml` (`:741,1243`) и коды `Rules.flash_size` safeboot (`firmware/safeboot/src/board/s3.rs:73-79`, `lite.rs:74-80`) | ≥ 6 |
| Режим/частота флеш-памяти | файлы sdkconfig; `release-images.py:253,298,321` | проверки заголовка образа (`release-images.py:795-830`) | 2 |
| Наличие/режим/объём PSRAM | `profile.rs` `Memory.psram` | sdkconfig `CONFIG_SPIRAM*` (`firmware/gateway/sdkconfig.defaults:34`, `sdkconfig.no-psram:5`, `firmware/hub/sdkconfig.defaults:43-44`, `sdkconfig.octal:7-8`, `firmware/safeboot/sdkconfig.defaults:19`); `release-images.py` `PSRAM_VARIANTS` (`:172-179`) и маркер сборки (`:612`); проверка eFuse в safeboot (`s3.rs:37-46,80-85`); `firmware/hub/src/resources.rs:58-76` | ≥ 4 |
| Выводы внешней PSRAM (ZBBridge-P CS18/CLK5) | `profile.rs` `ZBBRIDGE_PRO.memory.psram_pins` | `firmware/zbbp/sdkconfig.defaults:17-18`, перекрёстно проверено тестом `profile.rs:1292-1300`; safeboot `board/zbbp.rs` (снятие выбора) | 2 (проверено тестом) |
| Непригодная PSRAM (GW90-TI) | `profile.rs:779-838` (`psram: 0`, doc-комментарий) | `firmware/gw90/sdkconfig.defaults:2-7` + `gateway/sdkconfig.no-psram`; защита GPIO16 в `lines.rs` | 2 (текст + конфигурация) |

## A.2 Разметки разделов
<!-- source: #a2-partition-layouts sha256:45632dc7f593 -->

| Параметр | Источник | Потребители | Копии |
|---|---|---|---|
| Таблицы safeboot S3 4 МБ / 8 МБ | `firmware/hub/partitions-4mb.csv`, `partitions-8mb.csv` | `tools/make-partition-table.sh`, `release-images.py` `LAYOUTS[].csv/max_app` (`:105-107,122-124`); константы `hub_core::layout` `SAFEBOOT_4MB`… (`layout.rs:40-58`), проверяемые при загрузке (`layout.rs:386-436`) | 3 (CSV, константы Rust, `max_app`) |
| Таблица safeboot 16 МБ | `firmware/hub/partitions-16mb.csv` **и** `firmware/gw90/partitions.csv` (одинаковые строки разделов, проверено `diff` по строкам без комментариев; заголовки-комментарии различаются) | `layout.rs:334-349` (`safeboot16`), `release-images.py` `PR2_CSV`/`GW90_CSV`, `ci.yml` `MAX_APP_BYTES=6291456` (`:1243`) | 4 |
| Таблица lite 4 МБ | `firmware/lite/partitions-safeboot.csv` (+ `partitions.csv` из 0.5.0) | `layout.rs:304-332` (`lite`), `release-images.py` `LITE_CSV` (`:250`) | 3 |
| Штатная таблица Dongle-M / таблица SLZB-06 | `firmware/donglem/partitions.csv`, `firmware/slzb06/partitions.csv` | `layout.rs:225-300` (`dongle_files`), `release-images.py` `DONGLE` (`:213-246`), `ci.yml:741-744` | 2–3 |
| Идентичность разметки | два перечисления: `profile::FlashLayout` (`profile.rs:431-458`) и `layout::Layout` (`layout.rs:77-88`). Строки `safeboot-4mb`, `safeboot-8mb`, `safeboot-16mb`, `safeboot-lite-4mb`, `sonoff-dongle-m-stock` встречаются в `release-images.py` (`:104,121,222,322,1006,1181,1337`) | `layout` манифеста, паспорт, веб-прошивальщик (`zigbee-rs:tools/flasher_site.py:103`) | 3 пространства имён |

## A.3 Идентичности
<!-- source: #a3-identities sha256:1ac4083369ef -->

| Идентичность | Пример | Где задана | Где используется | Примечания |
|---|---|---|---|---|
| ID оборудования (`BoardProfile::id`) | `avatto-gw90`, `thread-br`, `dongle-m` | константы `profile.rs` | Имя хоста и SSID настройки `zrh-<id>-xxxx` (`crates/hub-core/src/dns.rs:148-156`, `firmware/espapp/src/names.rs:73-77`, `setup.rs:156-160`; `firmware/hub/src/net.rs:198,217`; `firmware/gateway/src/net.rs:257,301`). Повторная проверка переопределений `by_id` (`firmware/gateway/src/console.rs:302`) | **Виден пользователю**: переименование меняет имя mDNS и SSID точки доступа |
| ID платы в релизе (ключ канала обновлений) | `thread-br-s3-hub-8mb-opi`, `sonoff-zbbridge-pr2-matter`, `hmg01-plus-znp` | таблицы `release-images.py` | Хаб: `firmware/hub/src/resources.rs:58-76`, `firmware/gateway/src/safeboot.rs:32-38`, `firmware/gateway/src/update.rs:27-30`. Программа обновления: `firmware/safeboot/src/board/s3.rs:52-64`, `lite.rs:43-45,65-68`. Подписанные утверждения: `crates/hub-update/src/statement.rs:55-81`. А также паспорт, примечания к релизу (`tools/release-notes.py:75-79`), `ci.yml:1252-1258` и Home Assistant (по тексту в `release-images.py:337-338`) | ≥ 7 ручных отображений. Та же строка, что и ID оборудования, у 4 плат (`hmg01-plus`, `zbbridge-pro`, `avatto-gw90`, `sonoff-zbbridge-pr2`). Отличается у `thread-br` и `dongle-m`; у `slzb-06` нет релизного файла |
| Имя прошивки / семейство приложения | `tbr-hub`, `zrh-pr2`, `zrh-gw90` | `CONFIG_APP_PROJECT_VER` в 9 файлах sdkconfig (вместе с номером версии) | `firmware/hub/src/board.rs:37-43`, `Rules.image` в safeboot (`s3.rs:73,85`; `lite.rs:76,78`), `release-images.py`, семейство в `update.rs` шлюза | |
| Канал релиза | `stable`, `prerelease`, `dev` | `release-images.py:503` `channel()` | манифест | Не зависит от платы. «Канал Matter» — это *ID платы*, а не канал |
| Плата релиза NCP | `thread-br-h2-ncp`, `sonoff-zbbridge-pr2-h2-ncp` | `zigbee-rs:tools/ncp-release/boards.json:22-45` | `crates/hub-app/src/espncp.rs:71,94` | Между репозиториями, скопировано вручную |
| ID образов NCP (Gecko/TI) | `sonoff-dongle-m-mg24-ncp`, `cc2652p7-rf-bm-2652p4i-ncp` | релизы NCP zigbee-rs | `firmware/gateway/src/ncp.rs:455`, `firmware/gateway/src/tiflash.rs:185` (**один список для всех плат TI**) | Объём флеш-памяти радио проверяется во время работы (`crates/hub-core/src/tibsl/mod.rs:262-290`) |
| `SYS_GET_INFO.board` NCP | `esp-thread-br-zigbee-gw`, `sonoff-zbbridge-pr2` | сборка NCP zigbee-rs | `espncp.rs:68,95` | |
| Маркер сборки | `tbr-hub-build:features=…;psram=…;coredump=…` | сборка firmware/hub | `release-images.py:612-656`, `firmware/hub/src/resources.rs` | |

## A.4 Политика
<!-- source: #a4-policy sha256:235383bfcf99 -->

| Параметр | Источник | Потребители | Копии |
|---|---|---|---|
| Значения профиля ресурсов | `crates/hub-core/src/resources.rs:128-300` (измерены; `docs/no-psram.md`, `docs/lite-edition.md`) | `firmware/espapp/src/resources.rs:12-21` (выбор по функциям Cargo `lite`/`lite-znp` и PSRAM, обнаруженной при загрузке); `tools/check-gateway-stacks.sh:60-80` **разбирает исходник Rust регулярными выражениями** (`:60-110`: зависит от форматирования, три имени профилей) | 1 набор значений + чтение регулярками |
| Профиль ресурсов образа | неявно: функции крейта плюс обнаружение во время работы | проверки стеков в каждой задаче CI (`check-gateway-stacks.sh … psram|no-psram|lite`) | в каждой задаче CI |
| Функции редакции | `[features]` каждого крейта (`firmware/hub/Cargo.toml:56-163`, `firmware/gateway/Cargo.toml:48-142`) | списки функций в `build-hub-firmware.sh:92-137`; списки `features` в `release-images.py`; маркер сборки | 3 |
| Выбор платы | функции Cargo `board-pr2` (`firmware/hub/Cargo.toml:134`, bridge, safeboot), `board-gw90`, `board-zbbp` (safeboot), `proxy-dongle-m` (lite) или тонкий крейт на плату (`firmware/{donglem,slzb06,lite,lite-znp,gw90,zbbp}`) | `firmware/hub/src/board.rs:29-86`, `firmware/safeboot/src/board/mod.rs:23-45` (с матрицами `compile_error!`) | в каждом крейте |
| Поведение веб-прошивальщика | `web_install`, `usb_erase`, `connect`, шаги установки для каждой платы в `release-images.py` | `zigbee-rs:tools/flasher_site.py` (особый сценарий Dongle Max `:103,:324`; `HOST_INSTALL_PARTS` `:108`) | 2 репозитория |
| Статус оборудования / свидетельства | `*_HARDWARE_STATUS` в `release-images.py`; `tools/passport-evidence.json`; `untested` в `profile.rs` | паспорт, документация, предупреждение в журнале прошивки (`firmware/gateway/src/lib.rs:220-221`) | 3 |

## A.5 Стоимость добавления платы сегодня
<!-- source: #a5-cost-of-adding-a-board-today sha256:445a7de3bb9f -->

| Изменение | Изменено файлов |
|---|---|
| `cb6d5425` AVATTO GW90-TI (#197) | 47 (tools 10, docs 9, `firmware/gateway/src` 7, `firmware/gw90` 7, safeboot 4, hub-core 2, workflows 2, …) |
| `ace8b318` ZBBridge-PR2 (#202) | 50 (tools 10, `firmware/hub/src` 9, docs 6, `firmware/bridge/src` 5, hub-core 3, hub-app 3, …) |
| `e2b49b9c` редакция/канал zrh-pr2-matter (#216) | 23 (tools 7, docs 5, workflows 2, …) |

Эти числа получены из `git show --stat`. Документация и новый код
драйверов — законная часть каждого изменения. Правки инструментов,
workflow и выбора платы — это дублирование, на которое нацелен RFC.
