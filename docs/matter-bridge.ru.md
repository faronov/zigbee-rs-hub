[English](matter-bridge.md) | **Русский**
<!-- source: matter-bridge.md sha256:e3b0c44298fc -->

# Мост Matter (экспериментально)
<!-- source: #matter-bridge-experimental sha256:3f923e92cfd3 -->

Устройства Zigbee хаба в контроллерах Matter (интеграция Matter в Home
Assistant, Apple Home, Google Home, …) как **мостовые устройства**: хаб —
это узел Matter в своей сети Wi-Fi с Aggregator (endpoint 1) и по одному
мостовому endpoint (Bridged Node + Bridged Device Basic Information) на
каждое устройство Zigbee. Без Thread: единственное радио 802.15.4 платы, H2,
— это NCP Zigbee.

**Состояние: экспериментально, по желанию.** Выпускается отдельным
образом, **`zrh-pr2-matter`** (только для SONOFF ZBBridge-PR2; [установка
и переключение](#установка-zrh-pr2-matter)), рядом с `zrh-pr2`, в котором
Matter нет. Работает с **тестовой аттестацией** rs-matter (vendor 0xFFF1,
product 0x8001, отладочный DAC из Matter SDK): **не сертифицирован, и
сертификация не планируется**. Контроллеры об этом говорят: Home Assistant
нужен параметр test-net DCL его Matter Server, Apple Home предупреждает о
несертифицированном аксессуаре, Google Home нужны тестовые vendor и product
в проекте Google Home Developer Console ([контроллеры](#контроллеры)).
Сертифицированному продукту понадобились бы собственный vendor ID, цепочка
DAC от PAA, декларация сертификации и сертификация CSA.

**В Linux** мост входит в демон `zigbee-rs-hub` (статические бинарники,
образ контейнера, дополнение Home Assistant), **включён по умолчанию** и
работает с любым бэкендом (ZRHP, EZSP, ZNP): [в Linux](#в-linux) и
[linux.md](linux.ru.md#мост-matter).

| | |
|---|---|
| Плата | SONOFF ZBBridge-PR2 (ESP32-S3, 16 MB flash, 8 MB octal PSRAM); демон для Linux (x86_64, aarch64, armv6, armv7, mips, mipsel) |
| Образ | `zrh-pr2-matter` (версия приложения `zrh-pr2-matter-<version>`, id релизной платы `sonoff-zbbridge-pr2-matter`): `tools/build-hub-firmware.sh --layout pr2-matter` → `target-pr2-matter/` (feature `matter-bridge`, `firmware/hub/sdkconfig.matter`) |
| Стек | [rs-matter](https://github.com/project-chip/rs-matter) 0.5.1 (его стек, rs-matter-stack 0.5.1, как `rs_matter::stack`) + rs-matter-espidf 0.2.0 (хранилище NVS) (Rust, Apache-2.0), ревизии модели данных Matter 1.6 |
| Крейт | `crates/hub-matter` (проверяется на хосте), связка с прошивкой `firmware/hub/src/matter.rs`, связка с Linux `firmware/linux/src/matter.rs` (feature `matter`) |
| Ввод в сеть | по сети (mDNS `_matterc._udp`), код настройки + QR; BLE в прототипе нет (ниже) |
| API | `matter/status`, `matter/pairing`, `matter/commissioning/open`, `matter/reset`, `matter/config/set` ([device-support.md 14.13](device-support.ru.md#1413-мост-matter-в-разработке)) |
| Консоль | `matter` (состояние, ручной код, данные QR), `matter open` |
| Веб-интерфейс | **Settings › Matter**: состояние, контроллеры, код сопряжения, QR-код, «Open pairing», «Turn off»/«Turn on» (хаб перезапускается), «Reset Matter» |

## Установка zrh-pr2-matter
<!-- source: #installing-zrh-pr2-matter sha256:b3b9f8fb5820 -->

Каждый релиз хаба (`hub-v*`) содержит рядом с файлами zrh-pr2
`zrh-pr2-matter-<version>-app.bin` и `zrh-pr2-matter-<version>-full.bin`
(те же загрузчик, таблица разделов, otadata и updater, что у zrh-pr2:
отличается только приложение) и их запись в манифесте
`sonoff-zbbridge-pr2-matter`, помеченную как экспериментальная
(`"edition": "matter"`).

- **Новая установка:** запись веб-прошивальщика «SONOFF Zigbee Bridge Pro
  Gen2 … with the Matter bridge (experimental: Matter, test certificates;
  HA needs test-net DCL)», как для zrh-pr2
  ([sonoff-zbbridge-pr2.md](sonoff-zbbridge-pr2.ru.md): сначала бэкапы, затем
  полный образ со стиранием).
- **С zrh-pr2:** загрузите `zrh-pr2-matter-<version>-app.bin` в
  веб-интерфейсе хаба (**Settings › Firmware**: «Upload firmware file»,
  Update; его устанавливает updater). Wi-Fi, API-токен, сеть Zigbee и
  устройства сохраняются. Затем **Settings › Matter** показывает код
  настройки.
- **Обратно на zrh-pr2:** удалите хаб из всех контроллеров Matter (или
  **Settings › Matter › Reset Matter**), затем так же загрузите
  `zrh-pr2-<version>-app.bin`. Данные моста в NVS (`matter/*`,
  `matter_stack`) остаются неиспользуемыми; более поздний zrh-pr2-matter
  снова найдёт свой код настройки.

**В любую сторону дождитесь, пока новый образ станет последним рабочим
релизом**, прежде чем загружать что-то ещё: **Settings › Firmware**
показывает его в строке «Last good» (его версия и id платы, например `0.6.0
(sonoff-zbbridge-pr2-matter)`; `firmware/status` `last_good`,
`last_good_board`), когда он себя подтвердил, примерно через минуту
здоровой работы после старта (строка «Rollback» с пробным режимом исчезла).
До этого восстановление updater (неудачный пробный запуск, быстрые сбросы,
сбои) возвращает последний рабочий релиз предыдущего канала.

**Собственный канал обновлений.** Проверка обновлений хаба (**Settings ›
Firmware**, `firmware/status`) и сущность обновления Home Assistant ищут в
релизном манифесте id платы работающего образа (`firmware/status`
`board`), а updater устанавливает релиз того id платы, который его
попросили или на котором он работал последним (`sb/good`). zrh-pr2-matter
сообщает `sonoff-zbbridge-pr2-matter`, zrh-pr2 — `sonoff-zbbridge-pr2`:
хабу с zrh-pr2 никогда не предлагается zrh-pr2-matter, а zrh-pr2-matter
предлагаются только более новые релизы zrh-pr2-matter, но не zrh-pr2.
Переключение — всегда явная загрузка, как выше (или установка по USB);
updater PR2 принимает оба образа (образы `zrh-pr2-`). Мост Matter есть только
в образе zrh-pr2-matter: `tools/release-images.py` отклоняет релиз, если он
есть в других ELF или его нет в ELF zrh-pr2-matter.

## В Linux
<!-- source: #on-linux sha256:822f779e006f -->

Тот же мост (`crates/hub-matter`) в демоне для Linux
([linux.md](linux.ru.md#мост-matter)), feature `matter` (во всех релизных
бинарниках, и в MIPS), запускается, если в конфигурации не задано
`matter = false`; `matter/config/set` и кнопки «Turn off»/«Turn on»
веб-интерфейса переключают его при следующем старте (веб-интерфейс
перезапускает демон).

- **Сеть:** поддержка std в rs-matter (`os`): стек как узел «pre-existing
  Ethernet» на интерфейсах хоста (`UnixNetifs` из rs-matter, без loopback,
  мостов Docker, veth, VPN-туннелей и интерфейсов с именами WAN, первым —
  интерфейс маршрута по умолчанию, в OpenWrt — `br-lan`; или только
  `matter_interface`), UDP-сокеты на async-io, чьи многоадресные пакеты
  уходят через этот интерфейс (`IP_MULTICAST_IF`, `IPV6_MULTICAST_IF`): `[::]:matter_port` (5540) с двойным стеком для
  IPv6 и IPv4 и встроенный mDNS-ответчик rs-matter на `[::]:5353` с
  `SO_REUSEADDR` (и `SO_REUSEPORT` в macOS) рядом с Avahi хоста,
  systemd-resolved или zeroconf Home Assistant. Встроенный ответчик, а не
  Avahi через D-Bus: ему ничего не нужно от хоста (статический бинарник
  musl, контейнер в сети хоста, OpenWrt без Avahi), а его записи называют
  мост (имя хоста составлено из MAC-адреса интерфейса), поэтому никогда не
  конфликтуют с записями хоста.
- **Контейнеры:** сеть хоста (`docker run --network host`, `host_network`
  дополнения): mDNS — многоадресный и не проходит через мостовую сеть
  Docker.
- **Состояние:** `<каталог данных>/matter/`: `code`, `epmap`, `enabled`,
  `serial` (серийный номер Basic Information моста, случайный) и
  `kv/k_<key>` (блобы стека, как их раскладывает `DirKvBlobStore` из
  rs-matter); каждый файл заменяется атомарно.
- **Журнал:** ход работы rs-matter (сессии, его арена) — на уровне `debug`;
  его предупреждения и ошибки — всегда.
- **macOS** (сборка для разработки): mDNS только по IPv6 (там нет IPv4
  multicast из IPv6-сокета), а брандмауэр приложений блокирует входящий UDP
  неподписанных бинарников: для ввода в сеть его нужно разрешить.

## Контроллеры
<!-- source: #controllers sha256:a72d5587c9e1 -->

Мост вводится в сеть по сети кодом настройки (ручной код или QR-код:
**Settings › Matter**, консоль `matter`); хаб открывает своё окно ввода в
сеть при старте, пока его нет ни у одного контроллера, и на 15 мин после
«Open pairing». Из-за тестовой аттестации:

- **Home Assistant** (интеграция Matter с приложением Matter Server, которое
  до Home Assistant 2026.2 называлось дополнением): сначала включите его
  параметр test-net DCL: **Settings › Apps › Matter Server ›
  Configuration**, параметр `enable_test_net_dcl` включить, **Save**, затем
  перезапустите приложение (не Home Assistant). Без этого ввод в сеть
  завершается ошибкой «This device uses a test/development certificate».
  Затем **Settings › Devices & services › Add integration › Matter ›** «No,
  it's new» и код настройки (или сканирование QR в мобильном приложении).
  Matter Server, запущенному вне приложения, нужна собственная настройка
  test-net DCL. С этим контроллером мост и проверялся
  ([На плате](#на-плате)).
- **Apple Home:** QR-код или код настройки в приложении Дом; iOS
  предупреждает «Uncertified Accessory» и продолжает по «Add Anyway». В этой
  лаборатории не пробовали.
- **Google Home:** проект в Google Home Developer Console
  (console.home.google.com) с интеграцией Matter для vendor 0xFFF1 и product
  0x8001 в том аккаунте Google, который использует приложение Google Home на
  телефоне; без этого Google Home отказывается от тестового устройства. В
  этой лаборатории не пробовали.

Мостом могут пользоваться несколько контроллеров (Matter multi-admin):
«Open pairing» в **Settings › Matter**, затем ввод в сеть со следующего
контроллера.

## Почему rs-matter
<!-- source: #why-rs-matter sha256:ee94f1adb62b -->

Рассматривались три пути:

| | rs-matter (Rust) | esp-matter / connectedhomeip (C++) | хост в стиле Matterbridge (Node.js) |
|---|---|---|---|
| Совместимость с прошивкой | тот же язык, те же esp-idf-svc 0.54.2 / ESP-IDF 5.5.6 / Xtensa Rust 1.97 (rs-matter 0.5.1: MSRV 1.92) | вторая система сборки внутри CMake esp-idf-sys: GN/ninja connectedhomeip и его окружение Python (pigweed), checkout на несколько ГБ; esp-matter 1.5/1.6 хотят ESP-IDF 5.5.5+, 1.6.1+ — ESP-IDF 6.0 | вообще не на плате (нужен хост) |
| Поддержка моста | Aggregator, Bridged Node, BDBI, сгенерированные из IDL; метаданные узла — трейт (`Metadata::access`): endpoint могут появляться и исчезать во время работы | зрелая: динамические endpoint `endpoint::create`/`enable`, `examples/bridge_apps/zigbee_bridge` | зрелая |
| Размер | измерено ниже: **+783 KiB** приложения (все виды устройств), **+5 KB** статической внутренней RAM, состояние стека — в куче PSRAM | один пример лампы esp-matter: 1,48 MB flash, 195 KB статической D/IRAM (ESP32-C3, их документация); стоковый образ PR2 от SONOFF работает на нём | — |
| Сертификация | пока нет (README rs-matter: проверено с Google, Apple, Alexa, Home Assistant, SmartThings, IKEA Dirigera; «work towards certification») | эталонный SDK; продукты сертифицируются на нём | нет |
| Лицензия | Apache-2.0 (у нас MIT OR Apache-2.0: совместимо) | Apache-2.0 | Apache-2.0 |
| Интеграция с API | трейты Rust поверх сессии API внутри процесса хаба, как у моста MQTT | FFI C++ ⇄ Rust, собственная задача и блокировка стека CHIP | WebSocket API хаба по локальной сети |

Мост работает на самом новом релизе rs-matter, 0.5.1 (Matter 1.6,
разделение крейтов; Rust 1.92+, esp-idf-svc 0.54), — это возможно с тех пор,
как у хаба Xtensa Rust 1.97 и esp-idf-svc 0.54.2; прототип начинался на
0.4.1. Из rs-matter-espidf 0.2 (связка с ESP-IDF) мост использует хранилище
NVS (а значит, и драйвер embassy-time из esp-idf-svc, которого оно требует):
Wi-Fi принадлежит хабу, поэтому узел работает как узел с «уже существующим
Ethernet» (`run_eth` с `PreexistingEthernet`), а `firmware/hub/src/matter.rs`
даёт ему netif станции и собственные UDP-сокеты (`SO_REUSEADDR` рядом с
mDNS-ответчиком хаба на 5353; сокеты rs-matter-espidf его не ставят).

## Как это работает
<!-- source: #how-it-works sha256:29c0397065c5 -->

```text
 app thread (hub-app)            Matter thread (rs-matter, block_on)
 ──────────────────────          ─────────────────────────────────────────
 trusted API session ──frames──▶ Link (inbox) ──▶ Pump: Bridge::on_api
 (snapshot, device_*,            │                 ├─ endpoints (hub_matter::map)
  entity_*, entity_state)        │                 ├─ attribute changes → subscriptions
                                 │                 └─ endpoints come/go → node rebuilt
 entities/command ◀── requests ──┤ cluster handlers (OnOff, Level, Color, …)
 matter/* (RequestHook) ─────────┘ stack: UDP 5540, mDNS 5353 (IPv6 + IPv4)
```

- Как и мост MQTT, мост — клиент собственного API хаба
  (`App::connect_trusted`): он видит то же, что веб-интерфейс и Home
  Assistant; команды Matter становятся запросами `entities/command` и
  проходят те же проверки. Переполненный входящий буфер (256 кадров)
  обрывает сессию, и снимок новой сессии заменяет модель.
- Каждый кластер обслуживается одним обработчиком для всех endpoint с этим
  кластером; значения берутся из копии состояний сущностей в мосту. Одна
  версия данных на кластер (меняется, когда меняется значение любого
  endpoint: это всё равно корректная версия данных).
- Метаданные узла перестраиваются, когда устройства появляются, исчезают
  или меняют форму (интервью устройства добавляет сущности: раскладка ждёт
  2 с, пока они устоятся). PartsList endpoint 0 и 1 сообщается, новые
  endpoint сообщаются целиком.

### Устройства → endpoint
<!-- source: #devices--endpoints sha256:836cb3cee086 -->

Функции устройства делят один мостовой endpoint, пока их кластеры
различаются; функция, чьи кластеры уже заняты (второе реле, вторая
температура), идёт на дочерний endpoint, указанный в PartsList первого
endpoint (составное мостовое устройство: Home Assistant показывает одно
устройство). Мостятся только сущности без категории (настройки и
диагностика остаются в хабе), кроме батареи.

| Сущность хаба (`platform`, `device_class`) | Тип устройства Matter | Кластеры |
|---|---|---|
| `light`, цветовые режимы `onoff` | On/Off Light 0x0100 | On/Off (Lighting) |
| `light`, `brightness` | Dimmable Light 0x0101 | + Level Control (OnOff, Lighting) |
| `light`, `color_temp` | Color Temperature Light 0x010C | + Color Control (CT; физический диапазон из `min/max_color_temp_kelvin`) |
| `light`, `xy`/`hs` | Extended Color Light 0x010D | + Color Control (XY, CT) |
| `switch` (нет, `outlet`, `switch`) | On/Off Plug-in Unit 0x010A | On/Off |
| `sensor` `temperature` | Temperature Sensor 0x0302 | Temperature Measurement (°C/°F/K → 0,01 °C) |
| `sensor` `humidity` | Humidity Sensor 0x0307 | Relative Humidity Measurement (0,01 %) |
| `sensor` `illuminance` | Light Sensor 0x0106 | Illuminance Measurement (10000·log10(lx)+1) |
| `sensor` `pressure`, `atmospheric_pressure` | Pressure Sensor 0x0305 | Pressure Measurement (0,1 кПа) |
| `binary_sensor` `occupancy`, `motion`, `presence` | Occupancy Sensor 0x0107 | Occupancy Sensing (PIR) |
| `binary_sensor` `door`, `window`, `opening`, `garage_door` | Contact Sensor 0x0015 | Boolean State (`true` = закрыто) |
| `binary_sensor` `moisture` | Water Leak Detector 0x0043 | Boolean State (`true` = протечка) |
| `sensor` `battery` (%) | — (на первом endpoint устройства) | Power Source (Battery: BatPercentRemaining, BatChargeLevel) |
| `cover` | Window Covering 0x0202 | Window Covering: Lift (+ PositionAwareLift при `current_position`), Tilt (+ PositionAwareTilt), насколько позволяет сущность; 0 % = открыто, в 0,01 % (в HA 100 = открыто) |
| `climate` | Thermostat 0x0301 | Thermostat: Heating, Cooling или оба по `hvac_modes` (без Auto); LocalTemperature, уставки, SystemMode, ThermostatRunningState из `hvac_action` |
| `lock` | Door Lock 0x000A | Door Lock (без PIN, пользователей и расписаний; Lock/Unlock — timed-команды) |
| `fan` | Fan 0x002B | Fan Control: Off/Low/Medium/High, PercentSetting (33/66/100) |
| `valve` | Water Valve 0x0042 | Valve Configuration and Control (+ Level при наличии положения) |
| `sensor` `power`, `voltage`, `current`; `energy` (`total_increasing`) | Electrical Sensor 0x0510 | Electrical Power Measurement (AC), Electrical Energy Measurement (Imported, Cumulative), Power Topology (Node); на endpoint управления их же endpoint Zigbee (счётчик розетки — вместе с розеткой) |
| `sensor` CO2, CO, NO2, O3, PM1, PM2.5, PM10, TVOC, формальдегид, радон | Air Quality Sensor 0x002C | Concentration Measurement соответствующего газа (Numeric Measurement, единица хаба), Air Quality (по PM2.5, иначе по CO2) |
| `binary_sensor` `smoke`, `carbon_monoxide` | Smoke CO Alarm 0x0076 | Smoke CO Alarm (Smoke Alarm, CO Alarm: один endpoint на оба) |
| `event` `button`/`doorbell` (команды пульта) | Generic Switch 0x000F, по одному на тип события (не больше 8), каждый на своём endpoint | Switch (Momentary, MomentarySwitchRelease): каждое событие хаба — InitialPress и ShortRelease; каждая кнопка названа по типу события: Descriptor TagList (пространство имён Switches: On, Off, Toggle, Up, Down, Next, Previous, иначе Custom с именем в метке) и FixedLabel `ha_entitylabel`. Home Assistant добавляет эту метку к именам сущностей endpoint («Button (On)»), когда VendorID/ProductID мостового устройства — тестовые, а мост сообщает именно их (у устройства Zigbee нет вендора Matter); поэтому кнопка никогда не делит свой endpoint (и с батареей тоже) |

Команды: On, Off, Toggle (и OffWithEffect, OnWithRecallGlobalScene,
OnWithTimedOff как On/Off), MoveToLevel[WithOnOff] (`turn_on` с `brightness`
= уровень, `transition` = время перехода; без OnOff выключенная лампа его
игнорирует, как требует Matter), Step и Move как MoveToLevel,
MoveToColorTemperature / Step / Move (с ограничением физическим
диапазоном), MoveToColor (xy), StepColor. Stop ничего не делает (устройство
выполняет переход само). Шторы: UpOrOpen, DownOrClose, StopMotion,
GoToLift/TiltPercentage (`open_cover`, `close_cover`, `stop_cover`,
`set_cover_position`, `set_cover_tilt_position`); термостаты: запись
SystemMode и уставок, SetpointRaiseLower (`set_hvac_mode`,
`set_temperature`); замки: LockDoor, UnlockDoor; вентиляторы: запись FanMode,
PercentSetting (`turn_off`, `set_percentage`); клапаны: Open, Close
(`open_valve`, `close_valve`, `set_valve_position`). Значение, которое
задаёт команда, показывается сразу и возвращается назад, если хаб отклонил
команду; отчёт устройства его поправляет. Недоступное устройство отвечает
FAILURE.

Bridged Device Basic Information: `NodeLabel` — имя в хабе (только чтение:
имена принадлежат хабу), `VendorName`, `ProductName`,
`SoftwareVersionString`, `SerialNumber` (IEEE), `UniqueID` (ID устройства в
хабе), `Reachable` (доступность устройства; событие `ReachableChanged` при её
изменении).

### ID endpoint
<!-- source: #endpoint-ids sha256:7f3b581409e2 -->

Контроллер знает мостовое устройство по его endpoint, поэтому ID хранятся в
NVS (`matter/epmap`: `<device>#<index> <shape> <endpoint>` по строке):
устройство сохраняет свои endpoint, пока их форма та же; новая форма (лампа,
получившая цветовую температуру) — это новый endpoint; endpoint удалённого
устройства никогда не отдаются другому (ID только растут; после 0xFFFE они
начинаются заново с первого свободного).

### Состояние и сброс
<!-- source: #state-and-reset sha256:b451d9328e6b -->

| NVS | Содержимое |
|---|---|
| `matter/code` | код доступа для настройки и дискриминатор (создаются один раз, случайно, сохраняются при сбросах: «наклейка» хаба) |
| `matter/epmap` | карта endpoint |
| `matter/enabled` | `0`, когда выключено (`matter/config/set`) |
| `matter_stack/<hex key>` | блоки стека (хранилище rs-matter-espidf): fabric, ACL, базовая информация, счётчик событий. Блоки моста на rs-matter 0.4 (`matter_kv`, другой формат) стираются один раз: мост, обновлённый с него, вводится в сеть заново |

`matter/reset {confirm: true}` (веб-интерфейс «Reset Matter…») сбрасывает
только сторону Matter: заводской сброс стека (fabric, ACL: каждый контроллер
теряет хаб), новая карта endpoint, окно ввода в сеть снова открыто. Zigbee,
устройства, имена и настройки хаба остаются.

### Ввод в сеть
<!-- source: #commissioning sha256:4ded8cc14e87 -->

По сети: хаб объявляет `_matterc._udp` (дискриминатор, vendor и product),
пока его окно ввода в сеть открыто: при старте, пока его нет ни у одного
контроллера, и на 15 мин после `matter/commissioning/open` (консоль `matter
open`, веб-интерфейс «Open pairing»; так же добавляется второй контроллер
без помощи первого). Бит обнаружения в данных QR — «on IP network». Matter
нужен IPv6: образ включает IPv6 в lwIP (`firmware/hub/sdkconfig.matter`) и
создаёт link-local адрес станции, как только она поднимается; SLAAC
добавляет маршрутизируемый адрес там, где роутер объявляет префикс.

Собственный mDNS-ответчик хаба (`<host>.local`, `_http._tcp`,
`_zigbee-rs-hub._tcp`) и ответчик
rs-matter делят UDP 5353: у обоих сокетов `SO_REUSEADDR`, и lwIP
(`LWIP_SO_REUSE_RXTOALL`) отдаёт каждый multicast-пакет обоим.

Ввода в сеть по BLE в прототипе нет. Хаб уже в своей сети Wi-Fi, так что
BLE нёс бы только PASE, пока контроллер не достучится до него по сети; это
стоит контроллера BT и NimBLE (около 200 KB flash и 40–60 KB внутренней RAM
во время работы), а стек rs-matter связывает BLE с настройкой Wi-Fi (его
стек `wireless`). Все проверенные контроллеры вводят такие устройства в сеть
по сети (мосты на Ethernet делают так же). Продолжение, если какой-то
контроллер будет настаивать на BLE: BTP rs-matter с NimBLE (GATT-периферия
rs-matter-espidf) и кластер ввода в сеть Wi-Fi, сообщающий, что сеть хаба
подключена.

## Ресурсы (измерено)
<!-- source: #resources-measured sha256:1ea46b04a078 -->

`--layout pr2` против `--layout pr2-matter` из этой ветки (main с Xtensa Rust
1.97, esp-idf-svc 0.54.2, ESP-IDF 5.5.6; `tools/make-app-image.sh`,
`xtensa-esp32s3-elf-size -A`); мост со всеми видами устройств из таблицы
выше, на rs-matter 0.5.1:

| | zrh-pr2 | с matter-bridge | Δ |
|---|---|---|---|
| Образ приложения | 3 192 352 B | 3 945 664 B | +753 312 B (+736 KiB) |
| от слота приложения 6 MiB | 50,7 % | 62,7 % | осталось 2,35 MB |
| `.flash.text` | 2 672 904 | 3 335 264 | +662 360 |
| `.flash.rodata` | 438 584 | 526 408 | +87 824 |
| `.iram0.text` | 57 843 | 58 275 | +432 |
| `.dram0.data` + `.dram0.bss` | 55 596 | 60 364 | +4 768 |

На rs-matter 0.4.1 тот же мост занимал 783 KiB; первый прототип (лампы,
розетки, датчики, батареи) — 721 KiB, кластеры более редких видов — ещё
около 70 KB.

Время работы (куча): стек (`MatterStack`: транспортные буферы, сессии,
fabric, подписки, его bump-арена на 20 KiB) и future узла выделяются в куче,
которая на этой плате — PSRAM (`zrh_espapp::alloc`); модель моста — несколько
сотен байт на устройство. Внутренняя RAM во время работы: стек потока
Matter (24 KiB, см. ниже), поток реактора async-io-mini (3 KiB), PCB и буферы
lwIP для ещё двух UDP-сокетов.

Стеки (`tools/check-hub-stacks.sh` с добавленным потоком Matter, проверка в
CI): у каждой рекурсии в потоке Matter указана глубина
(`tools/stack-recursion.txt`: JSON API хаба, который он разбирает, отвергается
без разбора глубже `MAX_FRAME_DEPTH`; вытеснение событий rs-matter; короткие
списки моста сортируются вставками, а не рекурсивными сортировками core).
Его худший путь с рекурсиями — 21 024 B из бюджета 23 552 B стека 24 KiB;
ввод в сеть из Home Assistant использовал на плате 17,4 KB. Ни одной
инструкции compare-and-set в коде Rust (`tools/check-s32c1i.sh`).

Хостовые тесты: `cargo test -p hub-matter` (отображение, преобразования,
карта endpoint, мост и узел поверх настоящего движка устройств) и
`tools/matter-e2e/run.sh`: модель данных за собственным движком Interaction
Model rs-matter (сквозной стенд rs-matter, загружаемый по закреплённому
тегу, v0.5.1): значения, PartsList, чтение каждого атрибута каждого мостового
кластера без ошибок, команды и записи, доходящие до хаба как
`entities/command`, TagList и FixedLabel кнопок.

Криптография — RustCrypto (чистый Rust: P-256 на CPU, без аппаратного ECC);
mbedTLS (по умолчанию в rs-matter-espidf, аппаратные AES/SHA/MPI) — на
потом.

### На плате
<!-- source: #on-the-board sha256:be8bae2da000 -->

Лабораторный PR2 (режим hub, сеть Zigbee поднята, NCP 0.1.8 на 2 Мбод с
RTS/CTS), образ установлен updater PR2 (сеть, устройства и токен
сохранены); rs-matter 0.5.1; тестовое устройство Zigbee — «зоопарк
устройств» zigbee-rs на xG24 Explorer Kit (ниже):

| | zrh-pr2 (без устройств) | matter-bridge, доступен для ввода в сеть | введён в сеть (HA), датчики зоопарка | введён в сеть, пять исполнительных устройств зоопарка |
|---|---|---|---|---|
| Свободная внутренняя RAM | 116 100–120 100 B (мин. 71 200–79 400) | 82 600 B (мин. 61 300, на ESP-IDF 5.5.1) | 82 900 B (мин. 42 000) | 79 000–82 000 B (мин. 42 000) |
| Занято PSRAM | 67 KB | 141 KB | 179 KB | 191 KB |
| CPU (`hub cpu 5000`, % одного ядра) | — | поток Matter 0,4–0,9 % | поток Matter 0,4–0,9 % | поток Matter 0,4–0,9 % (поток приложения хаба 5,9 %) |
| Эхо NCP (`hub echo 100`) | — | среднее 12,9–13,8 мс, худшее 23–26 мс | среднее 13,1–13,3 мс, худшее 24 мс | среднее 13,2–13,4 мс, худшее 23 мс |
| Переполнения RX FIFO UART H2 | 0 | 0 | 0 | 0 |

Во время работы мост занимает около 37 KB внутренней RAM (стек его потока,
стек реактора, сокеты lwIP); минимум с момента загрузки достигается в первые
секунды после старта, с мостом или без. У образов на ESP-IDF 5.5.6 в этом
минимуме примерно на 25 KB меньше, чем на 5.5.1 (минимум zrh-pr2 —
103 800 B на 5.5.1).

Ввод в сеть из Home Assistant занял 13,6 с (поток Matter — 26 % ядра за эти
секунды, худшее эхо NCP 26 мс, внутренняя RAM не изменилась).

CPU в простое: rs-matter 0.4 опрашивал всё своё дерево future по таймерам 50
и 100 мс, даже когда ничего не происходило, около 2 мс на опрос (код из
flash, состояние в PSRAM): первая сборка занимала в простое 26–35 % ядра,
10–11 % — после того как прошивка стала округлять таймеры до сетки 100 мс и
обращаться к реактору async-io-mini, только когда сокет заблокировался бы.
0.5 ждёт пакетов: сетки больше нет (драйвер embassy-time из esp-idf-svc),
изменение для сокетов осталось, и поток Matter в простое занимает 0,4–0,9 %
ядра, остальное следует за трафиком mDNS в локальной сети (ответчик
rs-matter читает каждый запрос на 5353).

Сессии: на rs-matter 0.4 отчёт, который контроллер не подтвердил,
заставлял хаб завершить свою сессию CASE, а затем отвергать сообщения
контроллера в ней (`SessionNotFound`); Home Assistant так и не
восстанавливался (для продолжения нужен был повторный ввод в сеть). 0.5
держит такую сессию «defunct» и оживляет её при следующем сообщении
контроллера, что и наблюдалось в прогоне (`Peer did not acknowledge; marking
the session as defunct`, через секунду `Heard from the peer again; reviving
the session`): за 2 ч во введённом состоянии (53 мин, затем 75 мин на более
новом образе; между ними обновления, выход и подключение устройства, команды
и отчёты зоопарка) Home Assistant видел узел доступным при каждой ежеминутной
проверке.

С Home Assistant (2026.12, Matter Server версии 9.3 с включённым параметром
«test-net DCL» для тестовой аттестации), введённым в сеть по сети кодом
настройки:

- мост и каждое устройство Zigbee как мостовое устройство под ним;
- команды из HA: состояние устройства возвращается в HA через 0,3–0,8 с
  после вызова (ход шторы, собственный у устройства, 3–11 с);
- отчёты устройства в HA в пределах секунды после хаба;
- устройство удалено из хаба: его мостовой узел сразу исчезает из HA;
  подключено снова: новые endpoint (ID не переиспользуются) в HA через
  несколько секунд;
- обновление через updater во введённом состоянии: fabric сохранился; HA
  переподписался примерно через минуту после возвращения хаба (на 0.4 — после
  истечения подписки, через 1–2 мин);
- перезагрузка: те же код настройки и дискриминатор; `matter/reset` удаляет
  fabric и снова открывает окно (`commissionable`).

### Более редкие виды, с «зоопарком устройств»
<!-- source: #the-rarer-kinds-with-a-device-zoo sha256:521c9f0b3601 -->

«Зоопарк устройств» zigbee-rs (`examples/efr32mg24-device-zoo`,
`apps/device-zoo`: симулированные устройства на endpoint одного роутера,
стандартные кластеры ZCL, консоль для управления ими) на xG24 Explorer Kit,
по одному набору за раз, подключённый к лабораторному PR2 и видимый через
мост в Home Assistant (ввод в сеть по сети за 13,6–13,8 с), сначала на
rs-matter 0.4.1, затем на 0.5.1 (там, где результаты отличаются, — ниже). Хаб
разрешил каждое устройство своим общим уровнем (без определения):

| Устройство (endpoint зоопарка) | Кластеры Zigbee | Сущность хаба | Тип устройства Matter | Home Assistant |
|---|---|---|---|---|
| Штора (жалюзи с подъёмом и наклоном) | 0x0102 | `cover` (положение, наклон) | Window Covering (Lift, Tilt, с учётом положения) | `cover` blind: в 50 %, закрыть, открыть, остановить посреди хода (остановилась на 64 %), наклон 30 %: каждое положение в HA по мере движения мотора (4–7 с на ход) |
| Термостат (нагрев и охлаждение) | 0x0201 | `climate` (`off`/`heat`/`cool`, цель, `hvac_action`) | Thermostat (Heating, Cooling) | `climate`: изменения уставки и режима возвращаются за 0,3 с; локальная температура отслеживается; `heating`/`idle`, когда зоопарк сообщает ThermostatRunningState (zigbee-rs #69) |
| Дверной замок | 0x0101 | `lock` | Door Lock | lock/unlock 0,7–0,8 с (на 0.4 первая команда после ввода в сеть заняла 7 с; на 0.5 — 0,8 с); запирание или отпирание на самом устройстве в HA в пределах 2 с |
| Вентилятор | 0x0202 | `fan` (33/66/100 %) | Fan | `fan`: 33/66/100 % и выкл., 0,3 с; режим, заданный на устройстве, в HA в пределах 2 с |
| Розетка со счётчиком | 0x0006, 0x0B04 (V/10, A/1000, W/10), 0x0702 | `switch` outlet, мощность, напряжение, ток, энергия | On/Off Plug-in Unit + Electrical Sensor | вкл./выкл. 0,3 с; 101 Вт, 230,2 В, 0,438 А, 0,016 кВт·ч, как в хабе |
| Датчик дыма, датчик CO (две зоны IAS) | 0x0500 (0x0028, 0x002B) | `binary_sensor` smoke, carbon_monoxide | Smoke CO Alarm (оба на одном endpoint) | `binary_sensor` дыма и CO: включение и выключение примерно в пределах 1 с после уведомления зоны; обе зоны зарегистрированы (ZoneState 1) при подключении и переподключении с исправлением zigbee-rs #69 |
| Качество воздуха | 0x040D, 0x042A, 0x042D, 0x042E, 0x042B | датчики CO2, PM2.5, PM10, VOC, формальдегида | Air Quality Sensor | CO2, PM2.5, PM10, VOC (ppb), уровень качества воздуха; у формальдегида нет сущности в HA |
| Пульт | On/Off, Level Control (клиент) | `event` `action` (9 типов событий) | 8 endpoint Generic Switch, у каждого свой | каждое нажатие (toggle, on, off, step up/down) — `event` на своей кнопке примерно в пределах 1 с; кнопки названы «Button (On)», «Button (Off)», «Button (Step up)», … |

Также замечено:

- с пятью исполнительными устройствами зоопарка во введённом состоянии, в
  простое: поток Matter — 5,4–6,3 % ядра на 0.4, 0,4–0,9 % на 0.5 (таблица
  выше);
- устройство удалено из хаба: его мостовой узел сразу исчезает из HA;
  `matter/reset {confirm: true}` во введённом состоянии (fabric, который HA
  уже раньше отбросил): fabric 1 → 0, окно открыто, сторона Zigbee не
  затронута; удаление узла из HA удалило fabric хаба (fabric 0,
  `commissionable`);
- перезагрузка хаба и обновление во введённом состоянии: HA переподписался
  через 1–2 мин.

Найдено и исправлено по ходу: счётчик попадал на первый мостовой endpoint, а
не на endpoint своей розетки (теперь — с управлением своего же endpoint
Zigbee); общий уровень показывал TVOC и формальдегид как 0 ppm (теперь ppb);
зона IAS без определения теряла сущности при каждом перезапуске хаба (записи
устройств теперь хранят её ZoneType); у термостата зоопарка не было
ThermostatRunningState (zigbee-rs #69); каждая команда замка завершалась
ошибкой через 30 с, хотя замок подчинялся (хаб ждал Default Response; замок
отвечает Lock/Unlock Door Response: теперь он завершает команду, 0,3 с); зоны
IAS зоопарка не регистрировались (zigbee-rs #69: родитель роутера с
неизвестным IEEE-адресом).

## Ограничения, открытые вопросы
<!-- source: #limitations-open-questions sha256:6764c18a0086 -->

- Только тестовая аттестация, сертификация не планируется; тестовые VID/PID
  DCL (0xFFF1/0x8001). Matter Server в Home Assistant отвергает тестовые
  сертификаты, если не включён его параметр «test-net DCL» («This device uses
  a test/development certificate»); см. [Контроллеры](#контроллеры).
- UART H2 терял несколько байт (переполнения RX FIFO) во время старта Matter
  и CASE на 460 800 бод без управления потоком; с RTS/CTS PR2 на 2 Мбод — ни
  одного.
- Endpoint с несколькими типами устройств (температура + влажность на одном
  endpoint): Home Assistant их показывает; покажут ли оба Apple и Google,
  нужно проверить на оборудовании, иначе — по дочернему endpoint на каждый
  вид датчика.
- Нет кластера Actions (комнаты), нет Identify, нет Groups/Scenes на
  мостовых endpoint.
- У климата в хабе одна цель — уставка нагрева (охлаждения для термостата
  только с охлаждением): в режиме охлаждения запись уставки охлаждения Matter
  задаёт уставку нагрева устройства. Цель, зависящая от режима (уставка
  охлаждения в режиме охлаждения), — изменение общего уровня (интеграция HA,
  MQTT, веб-интерфейс), которое нужно сделать сначала. Нет режима Auto (у
  Thermostat в rs-matter такая возможность есть; у единственной уставки хаба
  нет мёртвой зоны).
- Дверные замки без PIN-кодов, пользователей, расписаний и событий замка
  (DoorLockAlarm/LockOperation в Matter); вентиляторы без Auto и
  MultiSpeed; не больше 8 endpoint Generic Switch на устройство (девятый тип
  события пульта, здесь `brightness_move_to_level`, отбрасывается). Home
  Assistant называет их только потому, что мостовые устройства сообщают
  тестовые vendor и product (собственным ID сертифицированного моста нужна
  была бы запись в его списке меток или чтобы Home Assistant называл Generic
  Switch по их TagList).
- У формальдегида есть кластер, но нет сущности в Home Assistant (интеграция
  Matter в HA его не показывает).
- Штора в Matter никогда не бывает «opening»/«closing»: в ZCL нет состояния
  движения; положения сообщаются по мере движения устройства.
- Раскладка, изменившаяся, пока мост выключен (обновление, меняющее
  отображение, устройство, чьи сущности изменили форму между перезапусками),
  даёт затронутым endpoint новые ID; сервер matter.js в Home Assistant тогда
  держал исчезнувший endpoint как устаревшую копию (повторное интервью её не
  убирало; команды к ней отвечают UNSUPPORTED_ENDPOINT), пока endpoint
  устройства снова не менялись при подключении.
- Команды отвечают SUCCESS, как только хаб их принял; статус ZCL от
  устройства не ждётся.
- Мост пропускает все устройства; выбор («в Matter» для каждого устройства) —
  на потом.
- `matter/config/set` применяется при следующем старте (веб-интерфейс
  перезапускает хаб).

## План HIL
<!-- source: #hil-plan sha256:a74b41a8308c -->

См. описание pull request прототипа, #204 (шаги, ожидаемые логи, вызов
ввода в сеть по сети из Home Assistant).
