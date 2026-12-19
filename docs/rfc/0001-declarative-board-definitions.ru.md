[English](0001-declarative-board-definitions.md) | **Русский**
<!-- source: 0001-declarative-board-definitions.md sha256:e3b0c44298fc -->

> **Сокращённый перевод; полный текст — в английской версии.** Здесь
> сохранены все разделы, решения, таблицы, примеры и команды; подробные
> ссылки на строки кода (`path:line`) и длинные обоснования — только в
> английском тексте.

# RFC 0001: декларативные описания плат и сборка прошивок по данным
<!-- source: #rfc-0001-declarative-board-definitions-and-data-driven-firmware-builds sha256:be6b7be90f3a -->

| | |
|---|---|
| Состояние | **Принят** (2026-12-09; решения в §0), **реализуется**: PR 2–8 слиты (2026-12-09 — 2026-12-10), PR 9 — черновик; см. [Состояние реализации](#состояние-реализации-2026-12-12). Документ — исследование и архитектура; его ссылки остаются на базовых ревизиях ниже. |
| Дата | 2026-12-09 |
| Область | `faronov/zigbee-rs-hub` (основная), `faronov/zigbee-rs`, `faronov/zigbee-rs-definitions` |
| Базовые ревизии | хаб `99fde27d` (main после #220); zigbee-rs `1700f4dc` (master после #78); zigbee-rs-definitions `c8650976` |
| Приложения | [A: карта зависимостей](0001/dependency-map.ru.md); прототип: [`research/boardc/`](../../research/boardc/README.ru.md) (описания всех 7 поставляемых плат, 6 разметок и 4 образов плюс 12 тестов эквивалентности) |

**Метки.** Каждое утверждение о коде несёт метку: **[I]** реализовано
(текущий код, со ссылкой); **[P]** предложено этим RFC; **[U]** не
проверено (никто не измерял и не запускал); **[PoC]** реализовано только в
`research/boardc`, вне рабочего кода.

**Содержание.** [Состояние реализации](#состояние-реализации-2026-12-12) ·
[0. Решения](#0-решения-2026-12-09) · [1. Кратко](#1-краткое-изложение) ·
[2. Архитектура](#2-существующая-архитектура-и-карта-зависимостей) ·
[3. Дублирование](#3-дублирование-и-проблемы-сопровождения) ·
[4. Альтернативы](#4-альтернативы) ·
[5. Рекомендуемая архитектура](#5-рекомендуемая-архитектура) ·
[6. Схема](#6-схема) · [7. Примеры плат](#7-конкретные-примеры-плат) ·
[8. Структура](#8-структура-репозитория-и-крейтов) ·
[9. Компилятор плат](#9-компилятор-плат-и-конвейер-сборки) ·
[10. Хост и NCP](#10-разделение-между-хостом-и-ncp) ·
[11. Сборка или время работы](#11-конфигурация-при-сборке-и-во-время-работы) ·
[12. Обратная совместимость](#12-обратная-совместимость) ·
[13. Безопасность](#13-безопасность-и-аппаратная-безопасность) ·
[14. План](#14-пошаговый-план) · [15. Тестирование и HIL](#15-тестирование-и-квалификация-hil) ·
[16. Открытые вопросы](#16-открытые-вопросы-и-что-вне-рамок) ·
[17. Последовательность PR](#17-последовательность-небольших-pr) ·
[Итоговый критерий](#итоговый-критерий-приёмки-достижим-ли-он)

---

## Состояние реализации (2026-12-12)
<!-- source: #implementation-status-2026-12-12 sha256:0c25a97b05c2 -->

Реестр и его компилятор в дереве: `boards/` (чипы, платы, разметки,
образы, сгенерированные `images.json` и `resources.json`; как добавить
плату — [`boards/README.md`](../../boards/README.ru.md)) и `tools/boardc`.
`research/boardc` — замороженный прототип. Ход работ по §17:

| PR (§17) | Состояние | Pull requests |
|---|---|---|
| 1 RFC + прототип | слит | #222 |
| 2 `tools/boardc`, схема, валидатор, `boards/` | слит | #223 |
| 3 Проверка эквивалентности | слит | #226 |
| 4 Генерируемые профили (`crates/hub-core/src/generated/profiles.rs`) | слит | #230 |
| 4a `pta` → `Pta { lines, enabled }` (решение Q5) | слит | #233 |
| 4b SLZB-06 разделён по радио (решение Q3): `slzb-06m`, `slzb-06mg24`, `slzb-06p7`, `slzb-06-cc2652p` | слит | #234 |
| — Скорости линии по прошивке радио в файле платы (решение Q4) | слит | #235 |
| 5 Слой образов: GW90-TI от начала до конца, затем семейство шлюзов и образы S3 | слит | #236, #239, #240 |
| 6 `release-images.py` читает `images.json` за флагом `--tables` | слит | #241 |
| 7 Таблицы релизов и список плат паспорта — из реестра | слит | #242, #243 |
| 7a Поле манифеста `hardware_tested` | слит | #245 |
| 7b (zigbee-rs) Подтверждение в прошивальщике для `hardware_tested: false` | слит | faronov/zigbee-rs#93 |
| 8 Входы проверок стеков — из `boardc` | слит | #247 |
| 9 Фрагменты sdkconfig для плат | черновик | #249 |
| 10a (zigbee-rs) Разводка UART в `boards.json` | слит | faronov/zigbee-rs#94, faronov/zigbee-rs#98 |
| 10, 11, 12, 13, 14 | не начаты | — |

§15.1 (DIY-заменитель lite для HIL) пересмотрен в #228. Его файла платы
(`boards/boards/diy/lite-proxy-h2.toml`) пока нет. eWeLink ZB-GW03 (#225,
образ `zrh-gw03`) появился после базовой ревизии RFC; его файл платы —
`boards/boards/eachen/zb-gw03.toml`.

---

## 0. Решения (2026-12-09)
<!-- source: #0-decisions-2026-12-09 sha256:94dac3bb0b3d -->

Сопровождающий принял направление RFC и ответил на открытые вопросы §16:

| Вопрос | Решение | Следствие |
|---|---|---|
| Q1 | Реестр — в **`boards/` верхнего уровня** zigbee-rs-hub. | §8.1 как написано. |
| Q2 | **Непроверенные платы помечаются экспериментальными в веб-прошивальщике** (GW90-TI, ZBBridge-P, HMG-01 Plus). | Перед установкой образа платы со `status = "untested"` — явное подтверждение «я понимаю, что плата не проверена»; управляется полем манифеста `hardware_tested: false` из реестра. Один PR хаба (поле) и один PR zigbee-rs (подтверждение) после PR 7. |
| Q3 | **Разделить SLZB-06 по радио сейчас.** | Три (сейчас четыре) файла плат, по одному на радио; `firmware/slzb06` (EZSP) собирается для MG21. ID оборудования меняется (а с ним имя хоста и SSID настройки) — допустимо: у образа нет релизного файла, плата не проверена. PR 4b. |
| Q4 | **Скорости линии остаются в файле платы** (`[link] line/fallback/boost`). | Без слоя политики прошивки NCP; плата, чья прошивка NCP меняет умолчания, меняет свой файл. |
| Q5 | **`pta: bool` становится `{wired, enabled}`** до черновиков #21 и #54. | `wired` — факт оборудования, `enabled` — политика. Thread BR и PR2 — `{wired: true, enabled: false}`. PR 4a. |
| Q6 | **Тонкие крейты шлюзов слить позже**, в фазе 13. | Сначала выбор `ZRH_IMAGE`, потом слияние. |
| Q7 | **Платы lite-класса в лаборатории нет**; есть ESP32-DevKitC и Waveshare ESP32-H2-Zero. | План в §15.1: выпущенный `zrh-lite` на DevKitC с выводами хоста HMG-01 Plus и NCP ESP32-H2 zigbee-rs на H2-Zero по UART на 460 800. Свидетельства заменителя — только для lite-класса (ZRHP), никогда не `hil-qualified` для HMG-01 Plus или GW90-TI. ZNP, загрузчик TI и Ethernet не покрываются. |
| Q8 | **zigbee-rs экспортирует разводку UART в `tools/ncp-release/boards.json`.** | Поле `wiring` генерируется тестом из констант BSP; PR 11 хаба сверяет `link.ncp.*` с закреплённым снимком. |
| Q9 | **Сгенерированный код коммитится**, с проверкой расхождений в CI (`cargo board check`). | §9.3 как написано. |

## 1. Краткое изложение
<!-- source: #1-executive-summary sha256:c68204a85e15 -->

1. **Структурированное ядро уже есть** [I]: `hub_core::profile::BoardProfile`
   — простые данные `no_std` с проверкой разводки и переопределениями
   `apply()` во время работы; семь плат — константы; пределы ресурсов —
   измеренные константы.
2. **Всё вокруг ядра продублировано вручную** [I]: каталог образов, объёмы
   флеш-памяти, режимы PSRAM, таблицы разделов, наборы функций, ID плат в
   релизах и имена прошивок записаны заново в скрипте сборки,
   `release-images.py`, `passport.py`, `release-notes.py`, 7 задачах CI и
   `hub-release.yml`, ~13 файлах sdkconfig, 8 CSV разделов,
   `hub_core::layout`, двух перечислениях разметок, модулях плат программы
   обновления и `match` по образам (приложение A).
3. Добавление GW90-TI затронуло **47 файлов**, ZBBridge-PR2 — **50**,
   редакции Matter для PR2 (без нового оборудования) — **23**.
4. **Пять пространств имён идентичности** [I]: ID оборудования, ID платы в
   релизе (канал обновлений), имя прошивки, плата релиза NCP и плата
   `SYS_GET_INFO` NCP; связаны вручную как минимум в 7 местах; ID
   оборудования виден пользователю (имя mDNS и SSID настройки).
5. **Рекомендация** [P]: сохранить типизированную модель Rust и добавить
   **декларативный реестр** в хабе (`boards/`, TOML с JSON Schema) из
   шести слоёв: чипы, платы, разметки, профили ресурсов, редакции, образы.
6. [P] **Компилятор плат** на хосте (`tools/boardc`, `cargo board …`)
   проверяет реестр и *генерирует коммитимые артефакты*: константы Rust,
   CSV разделов, фрагменты sdkconfig, `images.json` для Python, матрицы CI.
   CI проверяет, что они совпадают с описаниями.
7. [P] Прошивка остаётся специализированной при сборке (гибрид C): без
   парсера, рефлексии и лишней RAM.
8. [PoC] `research/boardc` **точно воспроизводит все 7 `BoardProfile`**,
   таблицы разделов (7 из 8 CSV), факты о выводах `HostChip` и входы
   сборки для 4 образов; негативные тесты покрывают 18 классов ошибок.
9. [P] **Обратная совместимость — жёсткое правило**: каждая строка
   идентичности, смещение раздела, ключ NVS, поле подписанного утверждения
   и манифеста сохраняются байт в байт.
10. [P] **Хост и NCP**: хаб владеет файлами плат шлюзов, включая сторону
    NCP; zigbee-rs сохраняет свои BSP `no_std` и остаётся источником ID
    релизов NCP; закреплённый снимок `boards.json` и проверка
    согласованности заменяют ручное копирование. Нового репозитория нет.
11. [P] Миграция — **12 фаз в 14 небольших, независимо откатываемых PR**
    (§14, §17); первые PR не меняют ни байта прошивки [U, пока не
    измерено].
12. [P] **Реалистичная промежуточная цель**: плата в существующем
    *семействе образов* добавляется одним файлом платы, одним файлом
    образа и одной записью свидетельств паспорта плюс документация.
13. **Полной цели ещё нужно**: выбор платы по данным вместо `cfg`
    `board-pr2`, строки интерфейса и поведение светодиодов как данные,
    модуль программы обновления на семейство чипов. Новые драйверы и
    чипы, а также свидетельства HIL всегда требуют работы.
14. **«Универсальная» прошивка во время работы** [P] возможна только
    *внутри* одного семейства (чип × флеш × PSRAM × разметка) и не
    рекомендуется для коммерческих плат до фазы 11.
15. **Главные риски**: незаметный дрейф идентичностей, изменения
    sdkconfig, устаревший текст; меры — проверки побайтовой
    эквивалентности, сравнение ELF/размеров и представительная матрица
    HIL.

## 2. Существующая архитектура и карта зависимостей
<!-- source: #2-existing-architecture-and-dependency-map sha256:3797435a8996 -->

### 2.1 Слои в реализации
<!-- source: #21-layers-as-implemented sha256:324f9d032006 -->

| Слой | Где | Что | Метка |
|---|---|---|---|
| Факты о чипе | `profile.rs` `HostChip`, `NcpChip` | ветви `match` Rust; использует `check()` | [I] |
| Сырые выводы платы | `crates/hub-core/src/board.rs` (Thread BR, `pr2`) | константы, которые прошивки bridge и hub используют **напрямую** | [I] |
| Профиль платы | `BoardProfile` с `NcpUart`, `NcpControl`/`NcpLoader`, `Ethernet`, `Led`, `Input`, `Console`, `Memory`/`FlashLayout`, `pta`, `uart_mux`, `buzzer`, `untested` | семь констант, `ALL`/`by_id` | [I] |
| Проверка | `BoardProfile::check`, `straps`, `is_reserved`, `psram_cs_line` | модульные тесты по платам | [I] |
| Переопределения во время работы | `BoardProfile::apply` (ключи `tx rx rts cts reset reset_od baud flow fallback boost`), консоль `board set`, обход кнопкой при загрузке | только шлюзы | [I] |
| Профили ресурсов | `resources.rs` (`PSRAM`, `NO_PSRAM`, `LITE`, `LITE_ZNP`, `HOST`) | выбираются при загрузке по функциям и обнаруженной PSRAM | [I] |
| Разметки флеш-памяти | `hub_core::layout` и отдельно `profile::FlashLayout` | два перечисления для одного понятия | [I] |
| Редакция | функции Cargo по крейтам | сущности «редакция» нет | [I] |
| Образ | тонкие крейты `firmware/{donglem,slzb06,lite,lite-znp,gw90,zbbp}` вызывают `zrh_gateway::run(&PROFILE)`; `firmware/hub` выбирает через `board-pr2` | наслоение sdkconfig в метаданных крейта или в `build-hub-firmware.sh` | [I] |
| Программа обновления | модуль выбирается по `cfg` цели и функциям `board-*` | один ELF на семейство плат | [I] |
| Релиз | ручные таблицы в `tools/release-images.py` | пишет подписанный `release-manifest.json` | [I] |
| Паспорт | `tools/passport.py` повторяет таблицы; свидетельства — в `passport-evidence.json` | | [I] |
| CI | по задаче на семейство образов с жёстко заданными `CHIP`/`FLASH_SIZE`/`MAX_APP_BYTES` и проверками `jq` | | [I] |
| Проверки стеков | `check-gateway-stacks.sh` читает Rust **регулярными выражениями** | | [I] |
| Сторона NCP | BSP zigbee-rs, `products/esp32-zigbee-ncp`, `tools/ncp-release/boards.json` | | [I] |
| Веб-прошивальщик | `zigbee-rs:tools/flasher_site.py` (особый сценарий Dongle Max) | | [I] |
| zigbee-rs-definitions | описания *устройств* в YAML с JSON Schema | прецедент «данные + схема + генератор» | [I] |

Полная карта «параметр → источник → потребитель» — в приложении A.

### 2.2 Повторно используемые абстракции (сохранить)
<!-- source: #22-reusable-abstractions-keep-them sha256:526b0079451a -->

`BoardProfile` и его подтипы — простые данные `Copy`, хорошая *цель* для
сгенерированного кода; `check()` и соседние функции хранят выстраданные
знания об оборудовании; `NcpLoader` уже описывает три загрузчика NCP;
`zrh_gateway::run(&'static BoardProfile)` принимает плату как значение
времени выполнения; `layout::check` отвергает чужую таблицу при загрузке;
`release-images.py` уже использует `tomllib`.

### 2.3 Оборудование, которому действительно нужны драйверы
<!-- source: #23-hardware-code-that-genuinely-needs-dedicated-drivers sha256:33ee26f0999f -->

Загрузчики Gecko XMODEM, ESP ROM и TI ROM; RMII Ethernet с двумя режимами
тактирования; управление GPIO16 при свободной шине флеш-памяти; обёртка
сброса PSRAM ZBBridge-P; возврат USB PHY на S3; светодиоды и зуммер PR2.
Декларативный файл их не заменяет — он может только *выбрать* их.

## 3. Дублирование и проблемы сопровождения
<!-- source: #3-duplication-and-maintenance-problems sha256:a6089dfdf4c5 -->

| # | Проблема | Метка |
|---|---|---|
| D1 | **Каталог образов скопирован вручную минимум 6 раз** (скрипт сборки, таблицы релизов, паспорт, примечания к релизу, CI, workflow релиза), плюс обратные отображения в прошивке и программе обновления | [I] |
| D2 | **Выбор платы функциями Cargo** (`board-pr2` в трёх крейтах, `board-gw90`, `board-zbbp`, `proxy-dongle-m`) с матрицами `compile_error!` | [I] |
| D3 | **Пространства имён идентичности связаны вручную** (ID оборудования и ID релиза совпадают у 4 плат и различаются у 2) | [I] |
| D4 | **Данные разделов в трёх формах**: CSV (две с одинаковыми строками), константы Rust, размеры в Python/CI; два перечисления | [I] |
| D5 | **Выводы вне профиля** (bridge, кнопка хаба `GPIO0`, зуммер PR2) | [I] |
| D6 | **Факты о чипах только в `match` Rust**: Python и CI не могут проверить выводы | [I] |
| D7 | **Проверки стеков разбирают Rust регулярками** | [I] |
| D8 | **Строки версий в 9 файлах sdkconfig** меняются вручную каждый релиз | [I] |
| D9 | **Текст расходится с кодом** (например, описание радио PR2 в `release-images.py`) | [I] |
| D10 | **У `pta` непоследовательный смысл и нет потребителя** | [I] |
| D11 | **Варианты плат неявные** (4/8 МБ × quad/octal только в Python) | [I] |
| D12 | **Копии между репозиториями** (две стороны канала S3 ↔ H2, ID релизов NCP, один список образов TI на три платы) | [I] |
| D13 | **Логика плат в веб-прошивальщике** другого репозитория | [I] |
| D14 | **Строки интерфейса для плат — ветви `cfg!`** | [I] |

Допущения, мешающие общей поддержке плат: функции Cargo и метаданные
esp-idf-sys статичны для крейта; программа обновления определяет плату по
`cfg`; ID релиза вычисляется в Rust; задачи CI написаны по семействам.

## 4. Альтернативы
<!-- source: #4-alternatives sha256:cc49b8d81e52 -->

| | Альтернатива | Вывод |
|---|---|---|
| A0 | Как есть + больше перекрёстных тестов | база сравнения: тесты только обнаруживают дрейф |
| A1 | Только Rust (крейты плат, `build.rs`) | отвергнута как единственный источник: Python, паспорт, CI и прошивальщик не читают данные |
| A2 | **Реестр TOML + компилятор на хосте, генерирующий коммитимые артефакты** (как Zephyr и ESPHome) | **рекомендуется** |
| A3 | YAML в стиле ESPHome (`packages`, `!include`) | отвергнута: PyYAML, неявное слияние, ловушки типизации |
| A4 | Devicetree в стиле Zephyr | взять только идеи (SoC/плата, привязки как схема, `board@rev`) |
| A5 | Универсальная прошивка с шаблонами Tasmota | только как поздний ограниченный вариант (§11) |
| A6 | Разбор описаний в `build.rs` каждой прошивки | отвергнута для фазы 1 |

Внешние ориентиры (ESPHome, PlatformIO, Zephyr, esp-hal/`esp-metadata`,
probe-rs, ESP-IDF, шаблоны Tasmota) и ссылки на них — в английской
версии.

## 5. Рекомендуемая архитектура
<!-- source: #5-recommended-architecture sha256:4bba373c1ca4 -->

### 5.1 Принципы [P]
<!-- source: #51-principles-p sha256:63e613f5532f -->

1. **Факты отдельно от политики**: чипы и платы описывают оборудование;
   разметки, профили ресурсов и редакции — политика; *образы* связывают
   их и владеют всеми идентичностями.
2. **Композиция вместо наследования**: только ссылки по ID, без цепочек
   `extends:`.
3. **Генерировать, коммитить, проверять**: `boardc gen` пишет файлы в
   дерево, CI запускает `boardc check`; сборкам прошивки `boardc` не нужен.
4. **Типы Rust остаются источником семантики**: сгенерированный код строит
   нынешний `BoardProfile`, `check()` остаётся проверкой хаба.
5. **Отказ по умолчанию**: неизвестные ключи, ID, ревизии и неподдерживаемое
   оборудование — ошибки; присутствующее, но не управляемое оборудование
   нужно *объявить* (`[[present]]`).
6. **Побайтовая эквивалентность до изменения поведения.**

### 5.2 Слои и идентичности [P]
<!-- source: #52-layers-and-identities-p sha256:44ffc78c3c38 -->

```
chips/       silicon facts (pins, strapping, flash/PSRAM pins, packages)   → validation
boards/      one physical board: host, NCP, link, Ethernet, LEDs, button,  → BoardProfile const
             buzzer, UART mux, PTA, present-but-undriven, variants, sources
layouts/     partition tables                                               → CSV, layout.rs consts, max_app
profiles/resources/  names for measured Resources consts (+ stack gate key) → selection, stack gates
profiles/editions/   feature sets + sdkconfig fragments + requirements      → feature lists, checks
images/      board × variant × edition × layout × resources                 → build plan, release-images
             + release board id, firmware name, updater, NCP targets,         tables, CI matrix, passport
             flasher behaviour, hardware status                               keys, flasher fields
```

| Идентичность | Владелец | Правило |
|---|---|---|
| ID оборудования (`board.id`) | файл платы | никогда не переименовывается: это имя mDNS и SSID настройки |
| ID платы в релизе = ключ канала обновлений | файл образа | никогда не переименовывается; один образ — один ID; редакции, которые не должны обновляться друг в друга (Matter), получают свой образ |
| Имя прошивки (семейство приложения) | файл образа | префикс `CONFIG_APP_PROJECT_VER`; версия — из `Cargo.toml` |
| Канал релиза | тег релиза | без изменений |
| Плата/образы релиза NCP | zigbee-rs | ссылка из `ncp.firmware_targets`, проверка по снимку (§10) |

### 5.3 Где живут скорости линии [P]
<!-- source: #53-where-the-link-rates-belong-p sha256:c35b3eae527f -->

Скорости UART зависят от **прошивки NCP**, а не только от разводки; на
фазе 1 они остаются в `[link]` файла платы (решение Q4 — оставить там).

### 5.4 Обоснование
<!-- source: #54-rationale sha256:8aa89c21bf04 -->

Сохраняется всё, что хранит знания об оборудовании (§2.2), и убирается
копирование (§3); подход Zephyr и ESPHome без взрыва вариантов PlatformIO
и без проверки только во время работы, как у Tasmota; прототип уже
доказал представление всех плат.

## 6. Схема
<!-- source: #6-schema sha256:de57ea3a545d -->

### 6.1 Выбор формата
<!-- source: #61-format-choice sha256:68868658c362 -->

**Выбор** [P]: TOML для авторов, JSON Schema (генерируется из типов Rust
через `schemars`) для редакторов и CI, экспорт JSON (`images.json`) для
Python и матриц GitHub Actions. TOML читается стандартным `tomllib`,
комментарии есть, неявной типизации почти нет, прошивке парсер не нужен.
[PoC] Все 30 файлов прототипа проходят проверку по сгенерированным схемам.

### 6.2 Версионирование [P]
<!-- source: #62-versioning-p sha256:acce3425b59f -->

У каждого файла `schema = 1`; добавочные необязательные поля версию не
меняют; ломающее изменение повышает версию, компилятор один релиз читает
N и N−1, `boardc migrate` переписывает файлы; схемы только генерируются.

### 6.3 Файл платы
<!-- source: #63-board-file-summary-of-fields-full-schema-in-researchboardcdefsschemaboardschemajson-poc sha256:1b062f8749fa -->

| Поле | Смысл |
|---|---|
| `id`, `name`, `vendor`, `model`, `revisions[]` | идентичность; `id` постоянен |
| `status` | `hil-qualified` \| `field-tested` \| `bring-up` \| `untested` |
| `sources[]` | обязательно: откуда взят каждый вывод |
| `host` | `chip`, `package`, `console`, `flash{…}`, `psram{…, usable, note}`, `layout` |
| `ncp` | `chip`, `part`, `flash_mb`, `firmware_targets[]`, `reset{…}`, `loader{kind=esp-rom\|gecko-uart\|ti-rom,…}` |
| `link` | UART хоста и NCP, выводы, `line`, `fallback`, `boost` |
| `ethernet` | `rmii{…}` \| `w5500-spi{…}` |
| `leds[]`, `button`, `buzzer`, `uart_mux` | GPIO, уровень, режим |
| `pta` | линии хоста и NCP (в реестре — `Pta { lines, enabled }`, решение Q5) |
| `present[]` | присутствующее, но не управляемое оборудование |
| `variants[]` | варианты модуля (`n4r2`, `n16r8`, …) |

### 6.4 Файл чипа
<!-- source: #64-chip-file sha256:140259b6ae10 -->

`gpio{output,input_only,strapping,flash,in_package_psram_cs,octal_psram,uart0,usb,rmii_data}`,
`idf_target`, `rust_target`, `roles`; [PoC] тесты сверяют их с hub-core
для каждого GPIO 0–63.

### 6.5 Файлы разметок, профилей ресурсов, редакций и образов
<!-- source: #65-layout-resource-profile-edition-and-image-files sha256:cb0d742eaac5 -->

[PoC] `research/boardc/defs/{layouts,profiles,images}`. Профиль ресурсов
намеренно **без чисел**: только имя константы Rust, ключ проверки стека и
`no_psram_build`; ёмкости остаются измеренными в Rust.

### 6.6 Ревизии и варианты [P]
<!-- source: #66-revisions-and-variants-p sha256:ee5949508503 -->

Варианты (флеш-память и PSRAM одной платы) перечисляются в одном файле;
ревизии с другой разводкой — отдельный файл с новым ID; нечёткого
сопоставления ревизий нет.

## 7. Конкретные примеры плат
<!-- source: #7-concrete-board-examples sha256:1c607734ce4d -->

Все примеры — реальные файлы прототипа; после понижения каждый **равен**
поставляемой константе `hub_core::profile`.

| Плата | Файл | Примечание |
|---|---|---|
| SONOFF ZBBridge-PR2 | [`defs/boards/sonoff/zbbridge-pr2.toml`](../../research/boardc/defs/boards/sonoff/zbbridge-pr2.toml) | обе стороны канала, PTA, BL8563 как `present` |
| SONOFF Dongle Max | [`defs/boards/sonoff/dongle-max.toml`](../../research/boardc/defs/boards/sonoff/dongle-max.toml) | штатная разметка, загрузчик Gecko на strapping MTDI (предупреждение), RGB-светодиод |
| HamGeek HMG-01 Plus | [`defs/boards/hamgeek/hmg01-plus.toml`](../../research/boardc/defs/boards/hamgeek/hmg01-plus.toml) | RX на GPIO36 «только вход» с подтяжкой на плате, backdoor TI ROM DIO15 |
| AVATTO GW90-TI | [`defs/boards/avatto/gw90-ti.toml`](../../research/boardc/defs/boards/avatto/gw90-ti.toml) | PSRAM есть, но `usable = false`; объявить её пригодной — ошибка (GPIO16) |
| Espressif Thread BR | [`defs/boards/espressif/thread-br.toml`](../../research/boardc/defs/boards/espressif/thread-br.toml) | пять вариантов модуля; W5500 проверяется, но не управляется |
| SONOFF ZBBridge-P, SMLIGHT SLZB-06 | `defs/boards/sonoff/zbbridge-pro.toml`, `defs/boards/smlight/slzb-06.toml` | выводы внешней PSRAM, сверенные с sdkconfig |

**ZBBridge-PR2** (сокращённо):

```toml
#:schema ../../schema/board.schema.json
schema = 1
id = "sonoff-zbbridge-pr2"
name = "SONOFF Zigbee Bridge Pro Gen2 (ZBBridge-PR2)"
status = "field-tested"

[host]
chip = "esp32s3"
console = "tinyusb-cdc"
flash = { size_mb = 16, mode = "dio", freq_mhz = 80 }
psram = { size_mb = 8, mode = "octal", usable = true }
layout = "safeboot-16mb"

[ncp]
chip = "esp32h2"
part = "ESP32-H2 v1.2"
flash_mb = 2
firmware_targets = ["sonoff-zbbridge-pr2-h2-ncp"]
reset = { gpio = 7, active = "low", drive = "open-drain", pulse_ms = 20 }
loader = { kind = "esp-rom", boot = { gpio = 8, active = "low", drive = "open-drain" }, hold_ms = 100 }

[link]
host_uart = 1
host = { tx = 17, rx = 18, rts = 15, cts = 16 }
ncp = { uart = 0, tx = "GPIO24", rx = "GPIO23", rts = "GPIO11", cts = "GPIO12" }
line = { baud = 921600, flow = true }
fallback = { baud = 460800, flow = false }
boost = { baud = 2000000, flow = true }
```

**AVATTO GW90-TI** — случай PSRAM:

```toml
[host]
chip = "esp32"
package = "ESP32-D0WDR2-V3"
console = "uart0"
flash = { size_mb = 16, mode = "dio", freq_mhz = 40 }
psram = { size_mb = 2, mode = "quad", in_package = true, usable = false,
          note = "chip select GPIO16 is the CC2652's reset line: images are built without PSRAM and drive GPIO16 low only with the flash bus idle" }
layout = "safeboot-16mb"
```

`boardc validate` [PoC] выдаёт для него *предупреждение* о непригодной
встроенной PSRAM; `usable = true` — *ошибка*.

**Пример образа** (`defs/images/zrh-pr2-matter.toml` [PoC]): от `zrh-pr2`
отличается только редакцией и имеет свой ID релиза:

```toml
id = "sonoff-zbbridge-pr2-matter"
firmware = "zrh-pr2-matter"
board = "sonoff-zbbridge-pr2"
edition = "matter"
resources = "psram"
layout = "safeboot-16mb"
crate = "firmware/hub"
cargo_features = ["board-pr2", "mqtt", "advanced", "ota-store", "catalog-fetch", "matter-bridge"]
target_dir = "target-pr2-matter"
updater = { crate = "firmware/safeboot", features = ["board-pr2"], target_dir = "target-safeboot-pr2" }
```

## 8. Структура репозитория и крейтов
<!-- source: #8-repository-and-crate-structure sha256:7d5cd0a78414 -->

### 8.1 Целевая структура [P]
<!-- source: #81-target-layout-p sha256:e0fcaed7534d -->

```
boards/                          # data (hub repo, top level)
  README.md                      # how to add a board
  schema/*.schema.json           # generated
  chips/  boards/<vendor>/  layouts/  profiles/{resources,editions}/  images/
  external/zigbee-rs-ncp-boards.json   # pinned snapshot (§10)
  generated/images.json          # for tools/*.py and CI (generated)
tools/boardc/                    # host crate, workspace member
crates/hub-core/src/generated/profiles.rs  # @generated consts, `include!`d by profile.rs
crates/hub-core/src/generated/layouts.rs   # @generated offsets/sizes
firmware/<crate>/sdkconfig.board.<image>   # @generated fragments
firmware/<crate>/partitions*.csv           # @generated (same rows)
```

### 8.2 Крейты-обёртки [P]
<!-- source: #82-wrapper-crates-p sha256:36e562d9f535 -->

На первых фазах остаются (функции Cargo и метаданные esp-idf-sys статичны
для крейта), но становятся пустыми оболочками, которые генерирует
`boardc`, пока фаза 9 не заменит их одним бинарником на семейство.

### 8.3 Выбор платы без функций [P, фаза 9]
<!-- source: #83-board-selection-without-features-p-phase-9 sha256:2e309467337d -->

`boardc plan` экспортирует `ZRH_IMAGE`, `ESP_IDF_SDKCONFIG_DEFAULTS` и
`--features`; `build.rs` выбирает сгенерированную константу; строки
интерфейса переезжают в поля файла платы. [U] Пересборка esp-idf-sys при
смене только `ZRH_IMAGE` в общем каталоге не измерена — по каталогу на
образ, как сейчас.

## 9. Компилятор плат и конвейер сборки
<!-- source: #9-board-compiler-and-build-pipeline sha256:215eede58af5 -->

### 9.1 Интерфейс [P]
<!-- source: #91-interface-p sha256:d6ff4500fb0f -->

Бинарник рабочего пространства `tools/boardc` с псевдонимом Cargo
(`[alias] board = "run -q -p hub-boardc --"`):

```
cargo board list                               # boards, images, layouts, status
cargo board validate [--strict]                # errors / warnings / info; --strict fails on warnings
cargo board inspect <board> [--variant v]      # lowered BoardProfile, pin map, straps
cargo board plan <image> [--json]              # crate, target, features, sdkconfig list, target dir, updater
cargo board gen                                # write every generated artifact
cargo board check                              # gen into a temp tree; fail on any diff (CI)
cargo board build <image> [--component app|safeboot|ncp]   # runs the plan (local convenience only)
cargo board matrix --json                      # CI matrix (images × checks)
```

`tools/build-hub-firmware.sh` остаётся тонкой обёрткой до фазы 9.

### 9.2 Что генерируется и когда
<!-- source: #92-what-it-generates-and-when sha256:e9b9f41a7fd8 -->

| Артефакт | Фаза | Проверка |
|---|---|---|
| константы `BoardProfile` | 3 | равенство значений; равенство `.rodata` и отчёта о размере |
| константы разметок + CSV | 8 | побайтовое равенство `.bin` |
| фрагменты sdkconfig платы | 7 | равенство *итогового* `sdkconfig` |
| `images.json` | 5–6 | побайтовое равенство `release-manifest.json` в пробных прогонах |
| матрица CI | 6 | те же задачи и проверки |
| таблица плат safeboot | 9 | равенство ELF по программе обновления |
| отображение ID релизов в прошивке | 9 | модульные тесты против старых функций |
| записи паспорта, таблицы документации, входы проверок стеков | 6 | тесты инструментов |
| метаданные веб-прошивальщика, цели NCP | 10 | тесты прошивальщика; проверка согласованности |

### 9.3 Конвейер [P]
<!-- source: #93-pipeline-p sha256:95add3e3a718 -->

```
boards/**/*.toml ──boardc validate──▶ findings (CI: errors fail; warnings listed in the job summary)
        │
        └─boardc gen──▶ committed: hub-core/src/generated/*, firmware/*/sdkconfig.board.*, partitions CSV,
                         boards/generated/images.json, schema/*.json
                         CI: boardc check (regenerate + git diff --exit-code)
images.json ──▶ tools/build-hub-firmware.sh / boardc plan ──▶ cargo build (unchanged toolchain, caches)
            ──▶ tools/release-images.py (tables read from images.json; build logic unchanged)
            ──▶ release-manifest.json ──sign-manifest.py──▶ signed release (unchanged)
            ──▶ passport.py, release-notes.py, CI matrix (fromJSON)
```

### 9.4 Что сохраняется [I → P]
<!-- source: #94-what-is-retained-i--p sha256:3d803d844492 -->

`BoardProfile` и его функции, константы `Resources`, `layout::check`, код
сборки образов в `release-images.py` (теряет только таблицы), подпись,
свидетельства паспорта, все проверки стеков и размеров, фаззинг и
веб-прошивальщик. **Ни парсер, ни рефлексия, ни выделения памяти не
попадают в прошивку.**

## 10. Разделение между хостом и NCP
<!-- source: #10-hostncp-sharing-strategy sha256:a351e36b328b -->

Варианты: (a) описания только в хабе — **рекомендуется для плат
шлюзов**; (b) общие описания в zigbee-rs — хорошо для фактов только о NCP
(уже `boards.json`); (c) общий крейт — отвергнут (расхождение версий);
(d) отдельный репозиторий — отвергнут; (e) версионированные артефакты —
уже используются.

Рекомендация [P]: файл платы хаба описывает **обе** стороны канала;
zigbee-rs сохраняет BSP `no_std` и `boards.json`; хаб держит
`boards/external/zigbee-rs-ncp-boards.json` — копию `boards.json` на
закреплённой ревизии, обновляемую тем же PR, что поднимает закрепление;
`boardc validate` проверяет существование целей, совпадение чипа, флаги
управления потоком и объём флеш-памяти; позже — `wiring` из zigbee-rs
(решение Q8, сделано в faronov/zigbee-rs#94 и faronov/zigbee-rs#98).
Цикла зависимостей нет; проверки совместимости во время работы остаются
там, где были.

## 11. Конфигурация при сборке и во время работы
<!-- source: #11-compile-time-vs-runtime-configuration sha256:1c8a5b3b84d2 -->

Сравнение: A — образы под плату (сегодня), B — универсальный выбор платы
во время работы, C — гибрид (**рекомендуется**: как A для каждого семейства
образов, переопределения только для разводки NCP).

**Должно оставаться на этапе сборки** [P]: архитектура и цель Rust; объём,
режим и частота флеш-памяти; включение/режим/выводы PSRAM; таблица
разделов; функции редакции; набор бэкендов; ID релиза; программа
обновления.

**Может задаваться во время работы** [I/P]: профиль ресурсов по
обнаруженной PSRAM [I]; выводы, скорости, управление потоком и линия
сброса UART NCP (`apply`) [I]; выводы светодиодов/кнопки/зуммера и
параметры PHY внутри семейства [P].

`apply()` уже безопасна по построению (проверка `check()`, «всё или
ничего», только локальная консоль, обход кнопкой при загрузке).
Универсальный образ (фаза 11) добавил бы выбор среди вкомпилированных
профилей, расширенные переопределения и загрузку, не управляющую ни одним
выводом до выбора профиля. Исключено: геометрия флеш-памяти, режим PSRAM и
разметка во время работы, переключение S3 ↔ ESP32, выводы из сети без
подтверждения кнопкой.

## 12. Обратная совместимость
<!-- source: #12-backward-compatibility sha256:0c56938c91d9 -->

**Правило [P]:** фазы 1–8 дают побайтово идентичные образы и манифесты
для каждого существующего образа или документируют и квалифицируют каждое
отличие. Явно сохраняются: ID плат в релизах (каналы обновлений, включая
отдельный `sonoff-zbbridge-pr2-matter`), имена прошивок, ID оборудования
(имена хостов, SSID), смещения и размеры разделов, восстановление и
передача safeboot (пространства NVS), подписанные манифесты и ключи,
проверки совместимости NCP, свидетельства паспорта, сеть Zigbee, счётчики,
реестр устройств, каталог, Wi-Fi, токены API, фабрики Matter, установки
через веб-прошивальщик, интеграция Home Assistant.

**Физическую идентичность отделить от идентичности редакции и канала**: у
PR2 одна *плата* и два *образа*; совпадение строк сохраняется, но на него
не опираются. Ничто не требует стирания флеш-памяти, повторного
подключения устройств или повторного ввода Matter.

## 13. Безопасность и аппаратная безопасность
<!-- source: #13-security-and-hardware-safety sha256:c76b3317e291 -->

### 13.1 Правила проверки
<!-- source: #131-validation-rules-poc--in-researchboardc-i--in-check-today-p--proposed sha256:b39522aee23a -->

Ошибки: вывод использован дважды; неверный GPIO, выход на выводе «только
вход»; выводы флеш-памяти, встроенной/octal PSRAM, консоли; внутренняя
подтяжка там, где её нет; управление потоком без RTS и CTS или только с
одной стороны; UART NCP на консоли; загрузчик без линии сброса; сброс PHY
на CS PSRAM; линии PTA или `present` на управляемых выводах; неподходящая
PSRAM; разметка больше флеш-памяти, невыровненные или перекрывающиеся
разделы; несовместимые редакция или профиль ресурсов; светодиоды без
драйвера; неизвестные ключи и значения; образ больше слота; неизвестная
цель NCP; неверный backdoor TI при установке; open-drain только для
активного низкого уровня; объявленная функция без драйвера.
Предупреждения: управляемая линия на CS непригодной PSRAM; strapping MTDI;
плата `untested` (релиз помечается экспериментальным); тактирование RMII
на strapping-выводе. Информация: прочие strapping-выводы. Статусы
(I/PoC/P) по каждому правилу — в английской версии.

### 13.2 Неизвестные ревизии и выводы от пользователя
<!-- source: #132-unknown-revisions-and-user-provided-pins sha256:56080cfee3d0 -->

Нечёткого сопоставления ревизий нет: отличающееся устройство — новый файл
платы. Выводы от пользователя — только через `apply()`. Файл платы — это
данные, проверяемые на ревью и в CI, устройство его никогда не загружает.
`boardc` использует только хостовые зависимости, закреплённые
`Cargo.lock`.

## 14. Пошаговый план
<!-- source: #14-incremental-roadmap sha256:f2b8d047eb56 -->

| Фаза | Польза | Риск регрессии | HIL | Приёмка |
|---|---|---|---|---|
| 0 Инвентаризация | общая карта | нет | нет | RFC прочитан |
| 1 Схема + валидатор | ошибки разводки ловятся до ревью | нет | нет | 7 плат валидны |
| 2 Проверка эквивалентности | данные привязаны к сегодняшним значениям | нет | нет | CI зелёный |
| 3 Генерация профилей | единый источник выводов | низкий | нет, если ELF не изменился | образы побайтово равны [U] |
| 4 Одна плата от начала до конца | доказан слой образов | низкий | нет | манифест равен |
| 5 Сравнение сгенерированного с исходным | убирает D1 для Python | средний | нет | все пробные прогоны равны |
| 6 Остальные платы и проекции | убирает D1/D7/D9 | средний (CI) | нет | выходы равны |
| 7 Фрагменты sdkconfig | убирает D8 | **средний-высокий** | если итоговый sdkconfig отличается | итоговый sdkconfig равен |
| 8 Объединение разделов | убирает D4 | средний | нет при равных байтах | `.bin` равен |
| 9 Safeboot + выбор платы | убирает D2/D3/D14 | **высокий** | **да** (PR2, GW90 или HMG-01 Plus, Thread BR) | поведение программы обновления на HIL равно |
| 10 Общие описания хоста и NCP | убирает D12 | низкий | нет | проверка проходит |
| 11 Универсальный режим (необязательно) | DIY-платы без сборки | высокий | **да** | отдельный ID образа |
| 12 Удаление устаревшего | меньше кода | низкий | нет | дубликатов не осталось |

## 15. Тестирование и квалификация HIL
<!-- source: #15-testing-and-hil-qualification sha256:12a1509f91a5 -->

**Проверки эквивалентности на каждом PR**: схема и негативные случаи;
детерминированная генерация; равенство профилей, `.rodata` и отчёта о
размере; равенство итогового sdkconfig; побайтовое равенство таблиц
разделов; маркеры сборки; ID каналов обновлений; размеры и стеки;
побайтовое равенство манифеста. **HIL** — только при изменении ELF или
сгенерированного артефакта: выводы при загрузке, связь с NCP и вход в
загрузчик, подключение и восстановление сети, обновление и откат
safeboot, ввод Matter.

**Представительная матрица HIL** [P] — по устройству на *класс*:

| Класс | Устройство | Покрывает |
|---|---|---|
| S3 + H2 (ZRHP, USB-консоль, octal PSRAM, safeboot 16 МБ) | ZBBridge-PR2 | zrh-pr2, zrh-pr2-matter, логика tbr-hub |
| S3 + H2, 4/8 МБ, quad PSRAM | плата Thread BR (лаборатория) | варианты tbr-hub, bridge |
| ESP32 + MG24 EZSP, штатная таблица | Dongle Max | zrh-donglem, загрузчик Gecko |
| классический ESP32 lite (ZRHP, без PSRAM) | **DIY-заменитель**: ESP32-DevKitC + ESP32-H2-Zero (§15.1) | zrh-lite (выпущенный образ с переопределениями); не ZNP, не загрузчик TI, не Ethernet |

Изменения только конфигурации с побайтово равными результатами HIL не
требуют. Уровни паспорта (`built`, `simulated`, `field-reported`,
`hil-qualified`) остаются условием релиза и генератором не задаются.

### 15.1 DIY-заменитель lite для HIL (решение Q7, пересмотрено 2026-12-09)
<!-- source: #151-diy-lite-proxy-for-hil-decision-q7-revised-2026-12-09 sha256:30e1f2591156 -->

**Оборудование**: ESP32-DevKitC и Waveshare ESP32-H2-Zero (модуля CC2652P7
нет). Заменитель — хост lite-редакции и ESP32-H2 с NCP ZRHP zigbee-rs по
UART.

**Покрывает**: выпущенный `zrh-lite` без изменений (классический ESP32,
4 МБ, без PSRAM, ZRHP по UART, профиль ресурсов lite, Wi-Fi, точка доступа
настройки, веб-интерфейс, API), программу обновления lite (установка и
откат), линию сброса NCP, переопределения платы. **Не покрывает**: ZNP,
загрузчик TI, RMII Ethernet, путь GPIO16/PSRAM GW90-TI, разметку 16 МБ.

**Прошивка хоста** — выпущенный `zrh-lite` с профилем HMG-01 Plus; на
консоли UART0:

```
board set baud=460800 reset_od=1
restart
```

**Прошивка NCP** — NCP ESP32-H2 zigbee-rs с транспортом UART без RTS/CTS
(в `examples/esp32-ncp` zigbee-rs):

```
cargo build --release --no-default-features --features esp32h2,transport-uart,thread-br-h2
```

**Разводка** (3,3 В, общая земля):

| ESP32 (DevKitC) | ESP32-H2-Zero | Функция | Примечания |
|---|---|---|---|
| GPIO4 | GPIO23 (U0RXD) | UART: TX хоста → RX NCP | TX профиля HMG-01 Plus |
| GPIO36 (SENSOR_VP) | GPIO24 (U0TXD) | UART: RX хоста ← TX NCP | только вход, без подтяжки: **10 кОм к 3,3 В** |
| GPIO16 | EN (CHIP_PU) | сброс NCP, активный низкий | open-drain (`reset_od=1`) |
| GPIO32 | — | линия загрузчика TI профиля | **не подключать** |
| GPIO33 | — | выход переключателя UART профиля | не подключать |
| GPIO35 | кнопка → GND, 10 кОм к 3,3 В | кнопка пользователя | только вход |
| GPIO14 | светодиод → 330 Ом → GND | светодиод состояния | необязательно |
| GND | GND | | |

Избегайте strapping-выводов ESP32 (0, 2, 5, 12, 15) и выводов флеш-памяти
(6–11), а на H2 — GPIO8, GPIO9, GPIO25 и USB GPIO26/27. На модуле WROVER
GPIO16/17 заняты PSRAM — используйте другие выводы и переопределите их
(`board set reset=27 baud=460800 reset_od=1`). [U] Модуль DevKitC и вывод
EN на H2-Zero нужно проверить.

**Реестр**: заменитель получает файл платы
`boards/boards/diy/lite-proxy-h2.toml` (`status = "bring-up"`) и тест,
связывающий его с переопределениями HMG-01 Plus; свидетельства —
заменителя для lite-класса (ZRHP), никогда не `hil-qualified` для HMG-01
Plus или GW90-TI.

**Контрольный список**: загрузка и выводы при сбросе; переопределения и
обход кнопкой; сессия ZRHP на 460 800; сброс NCP хабом; создание сети,
подключение, опрос, повторное подключение, бэкап и восстановление;
установка и откат программы обновления; куча при пределе устройств;
точка доступа настройки и кнопка привязки.

## 16. Открытые вопросы и что вне рамок
<!-- source: #16-open-questions-and-non-goals sha256:e2d0c255af2b -->

Все девять вопросов (Q1 — место реестра, Q2 — непроверенные платы в
прошивальщике, Q3 — разделение SLZB-06, Q4 — скорости линии, Q5 — `pta`,
Q6 — слияние крейтов шлюзов, Q7 — плата lite-класса для HIL, Q8 — разводка
в `boards.json`, Q9 — коммитить ли сгенерированный код) решены, см. §0.

**Вне рамок**: новые платы и драйверы, разбор во время работы на
устройствах, изменение идентичностей, разметок, ключей NVS и полей
манифеста, замена BSP zigbee-rs, новый репозиторий, сертификация Matter,
новые значения профилей ресурсов, универсальная прошивка в стиле Tasmota
по умолчанию.

## 17. Последовательность небольших PR
<!-- source: #17-sequence-of-small-independently-reviewable-prs sha256:8266942b645e -->

| PR | Фаза | Содержание | Меняет байты прошивки? |
|---|---|---|---|
| 1 | 0 | RFC + прототип | нет |
| 2 | 1 | `tools/boardc`, схема, валидатор, `boards/` для 7 плат, CI `cargo board validate` | нет |
| 3 | 2 | проверка эквивалентности | нет |
| 4 | 3 | профили hub-core генерируются, `boardc check` в CI | **нет** ожидается [U до измерения] |
| 4a | 3 | `pta` → `{wired, enabled}` | нет |
| 4b | 3 | SLZB-06 по радио | да, только zrh-slzb06 (ID платы); релизного файла нет |
| 5 | 4 | слой образов: GW90-TI, затем все | нет |
| 6 | 5 | `release-images.py` читает `images.json` | нет |
| 7 | 6 | таблицы убраны из инструментов; матрица CI и таблицы документации генерируются | нет |
| 7a | 6 | поле манифеста `hardware_tested` | нет; манифест получает поле |
| 7b (zigbee-rs) | 6 | подтверждение в веб-прошивальщике | — |
| 8 | 6 | входы проверок стеков из `boardc` | нет |
| 9 | 7 | фрагменты sdkconfig | **нет**, если итоговый sdkconfig равен, иначе HIL |
| 10 | 8 | разметки генерируются, одно перечисление | нет |
| 10a (zigbee-rs) | 10 | `boards.json` экспортирует разводку UART | нет |
| 11 | 10 | проверка согласованности NCP | нет |
| 12 | 9 | таблица плат safeboot и отображение ID релизов генерируются | возможно (HIL на 3 классах) |
| 13 | 9 | выбор платы `ZRH_IMAGE`; `board-*` становятся псевдонимами; строки интерфейса из файлов плат | да (HIL) |
| 14 | 12 | удалить псевдонимы, дубликат CSV и устаревшие таблицы | нет |

Фаза 11 (необязательный универсальный режим) в эту последовательность не
входит и получит свой RFC после PR 13.

## Итоговый критерий приёмки: достижим ли он?
<!-- source: #final-acceptance-criterion-achievable sha256:021edb72bece -->

**Полностью и сегодня — нет**: статические метаданные Cargo/esp-idf-sys
(новый образ — крейт или выбор через окружение, фаза 9); пути кода под
`cfg!` для конкретных плат; новые виды оборудования требуют драйверов;
прошивка NCP для новой разводки — сборка zigbee-rs; свидетельства HIL и
документация — ручная работа.

**Реалистичная промежуточная цель (после PR 11, до работы над
safeboot):** для платы из существующего семейства образов достаточно
файла платы, файла образа (или варианта существующего), записи
свидетельств паспорта и документации; всё остальное генерируется. **После
PR 13** крейт-обёртка и строка `cfg` в программе обновления исчезают для
двух существующих семейств.

*Метод:* чтение указанных файлов на базовых ревизиях и `git show --stat`
коммитов плат, тесты прототипа (`cd research/boardc && cargo test`,
12 пройдено на Rust 1.98). Оборудование не использовалось; утверждения о
побайтовой идентичности в поздних фазах — **[U]**, пока их PR не измерят.
