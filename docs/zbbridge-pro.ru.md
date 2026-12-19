[English](zbbridge-pro.md) | **Русский**
<!-- source: zbbridge-pro.md sha256:e3b0c44298fc -->

# SONOFF Zigbee Bridge Pro: установка lite-редакции
<!-- source: #sonoff-zigbee-bridge-pro-installing-the-lite-edition sha256:c39691d92aae -->

**Состояние: есть отчёт (0.7.x).** У тестировщика на плате работает хаб
(`zrh-zbbp` 0.7.x); полной проверки пока нет, поэтому релиз по-прежнему
помечает образ как экспериментальный. Его updater версии 0.6.0 выявил
проблему с PSRAM, описанную в разделе
[Известные проблемы](#известные-проблемы) (исправлена в #201). Хаб работал
и на вашей плате? См. [Сообщить о проблеме](../README.ru.md#сообщить-о-проблеме). Образ (`zrh-zbbp`) и его updater собираются в CI с проверками
размера, а профиль платы проверен хостовыми тестами по шаблону Tasmota. Пины
взяты из шаблона Tasmota, прошивальщика радио Tasmota и обсуждения Tasmota
#14419 (источники ниже). Чипы — по фотографиям платы V1.1 (2021.11.12) от
тестировщика. Сохраните бэкапы, которые делаются на этой странице: это путь
назад.

В SONOFF Zigbee Bridge Pro (ZBBridge-P):

- ESP32-D0WD-V3 (ревизия 3);
- 4 MB SPI flash (Zbit ZB25VQ32 на экземпляре тестировщика);
- ESP-PSRAM16H, 2 MB PSRAM;
- радиомодуль CoolKit SM-031 (TI CC2652P1F).

У него только Wi-Fi (Ethernet нет). Разъём micro-USB — только для питания:
чипа USB–UART нет, поэтому ESP32 прошивается через разъём J3 адаптером
USB–UART.

Образ хаба для него — **ZNP-образ lite-редакции, собранный с поддержкой
PSRAM**, `zrh-zbbp`:

- использует бэкенд ZNP и не имеет MQTT, как `zrh-lite-znp`;
- работает на таблице safeboot для lite, с собственным updater;
- 2 MB PSRAM дают ему профиль хаба с PSRAM: без предела устройств, знания
  интервью всех устройств хранятся в RAM.

Общие сведения — в [lite-edition.md](lite-edition.ru.md); у HMG-01 Plus своя
страница ([hmg01-plus.md](hmg01-plus.ru.md)).

## Почему отдельный образ
<!-- source: #why-an-image-of-its-own sha256:06b55d11668d -->

`zrh-lite-znp` для HMG-01 Plus собран без поддержки PSRAM. Планировался один
образ на обе платы, но так не получается по следующим причинам:

- **Пины PSRAM фиксируются при сборке образа, а у двух плат они разные.**
  PSRAM этой платы сидит на GPIO18 (chip select) и GPIO5 (тактовая), а не на
  GPIO16/17, как у ESP-IDF. Сборка Tasmota `tasmota32-zbbrdgpro` задаёт
  `CONFIG_D0WD_PSRAM_CS_IO=18` и `CONFIG_D0WD_PSRAM_CLK_IO=5`. На HMG-01 Plus
  эти пины — MDIO LAN8720 и выключатель его питания. ESP-IDF опрашивает
  PSRAM на них при каждой загрузке, ещё до запуска прошивки.
- **Плату нужно знать до того, как управлять первым пином.** Сброс радио
  HMG-01 Plus (GPIO16) и пины Ethernet на этой плате — это UART радио, линия
  загрузчика, светодиод, RTC и кнопка. Updater (с Ethernet) тоже управлял бы
  ими.
- **Образ без PSRAM закладывает решения по памяти при сборке.** Около 30
  мест в прошивке шлюза, а также число буферов Wi-Fi и lwIP рассчитаны при
  сборке на плату без PSRAM. Например, один сетевой интерфейс за раз,
  меньшие стеки и HTTP-сервер, запускаемый при загрузке. С этими размерами
  измерялись пределы устройств HMG-01 Plus.
- **Атомики Rust.** С PSRAM куча Rust переезжает в PSRAM, где
  compare-and-set S32C1I у ESP32 не атомарен между ядрами. Поэтому образ с
  PSRAM собирает свой код Rust с `-s32c1i`, и каждый атомик вызывает функции
  ESP-IDF с проверкой блокировки. Это безвредно, но медленнее, и HMG-01 Plus
  это не нужно.
- **Ревизия чипа.** Без обходного пути для кеша PSRAM образу нужна ревизия
  ESP32 3 (`CONFIG_ESP32_REV_MIN_3`). У этой платы она есть; образы lite
  минимум не задают.

Измерено (локальная сборка, ESP-IDF v5.5.1, тот же исходный код; CI печатает
свои числа в задании `zbbp`):

| Байт | `zrh-lite-znp` (без поддержки PSRAM) | `zrh-zbbp` (с поддержкой PSRAM) | Разница |
|---|---:|---:|---:|
| Образ приложения | 2 782 256 | 2 781 616 | −640 |
| `.flash.text` + `.flash.rodata` | 2 669 088 | 2 663 416 | −5 672 |
| IRAM (`.iram0.text`) | 95 235 | 100 111 | +4 876 |
| Статическая внутренняя DRAM (`.dram0.data` + `.bss`) | 33 288 | 33 708 | +420 |
| Осталось в слоте приложения 2 880 KiB | 166 864 | 167 504 | |

Его updater (только Wi-Fi, без драйвера Ethernet) занимает 831 056 B слота
factory на 896 KiB; у HMG-01 Plus — около 875 KB.

Сама поддержка PSRAM стоит около 5 KB IRAM (драйвер PSRAM ESP-IDF) и 0,4 KB
статической DRAM. Сборка с PSRAM выкидывает пути кода для работы без PSRAM
(счётчики кучи Rust, переключение исключительной сети), поэтому её flash
чуть меньше. На плате без PSRAM эта IRAM была бы потеряна для кучи. Размер
никогда не был препятствием; препятствия — пины, определение платы и
измеренные размеры для работы без PSRAM.

## Профиль платы
<!-- source: #board-profile sha256:7f3634815854 -->

`hub_core::profile::ZBBRIDGE_PRO` (консоль `board`). Шаблон Tasmota (ниже)
перечисляет компоненты в своём порядке GPIO: позиции 0–5 — GPIO0–5, затем
GPIO9, 10, 12–27, 6–8, 11 и 32–39. Компонент — это его индекс в Tasmota × 32
плюс номер экземпляра. Хостовый тест `the_zigbee_bridge_pro_has_tasmotas_pins`
его расшифровывает.

```json
{"NAME":"Sonoff Zigbee Pro","GPIO":[0,0,576,0,480,0,0,0,0,1,1,5792,0,0,0,3552,0,320,5793,3584,0,640,608,32,0,0,0,0,0,1,0,0,0,0,0,0],"FLAG":0,"BASE":1}
```

| Функция | ESP32 | Источник |
|---|---|---|
| UART радио | ESP32 TX GPIO19 → радио, радио → ESP32 RX GPIO23; 115 200 Бд 8N1, без управления потоком | шаблон: Zigbee Tx (3552) / Zigbee Rx (3584); `cc2652_flasher.be` «Rx=23 Tx=19»; документация Zigbee в Tasmota: «Communication is always 115200 bps 8N1» |
| Сброс радио | GPIO15, активен низким уровнем (strap MTDO: подтянут вверх при сбросе ESP32, поэтому радио остаётся вне сброса) | шаблон: Zigbee Rst 1 (5792); `cc2652_flasher.be` «Rst-1=15» |
| ROM-загрузчик радио (BSL) | GPIO22 → DIO_8 радио, активен низким уровнем, удерживается через сброс | шаблон: Zigbee Rst 2 (5793); `cc2652_flasher.be` «Rst-2=22», «reset the MCU with DIO_8 low»; `sonoff_zb_pro_flasher.be` CCFG `0xC5FE08C5` («BSL … DIO_8 LOW») |
| Светодиод (управляется) | GPIO2, синий (Wi-Fi), горит при низком уровне: шаблоны состояний хаба ([lite-edition.md](lite-edition.ru.md#светодиод-и-кнопка)) | шаблон: LedLink_i (576); цвет: обсуждение #14419 |
| Светодиод, не управляется | GPIO21, зелёный (Zigbee), горит при низком уровне | шаблон: Led_i 1 (320) |
| Кнопка S1 | GPIO27, нажата = низкий уровень, внутренняя подтяжка включена | шаблон: Button 1 (32) |
| Зуммер | GPIO4, пассивный: держится в низком уровне с первых инструкций, никогда не звучит | шаблон: Buzzer (480); «will need PWM» (#14419) |
| PSRAM | chip select GPIO18, тактовая GPIO5 (`firmware/zbbp/sdkconfig.defaults`); зарезервированы, как и flash GPIO6–11. Updater держит chip select в высоком уровне, а тактовую — в низком ([Известные проблемы](#известные-проблемы)) | Tasmota `platformio_tasmota_env32.ini`, окружение `tasmota32-zbbrdgpro`; #14419: «PSRAM CS: GPIO18 - PSRAM CLK: GPIO5 … GPIO 16/17 seem not connected» |
| RTC, не управляется | RTC с трёхпроводным интерфейсом типа DS1302 и батарейкой-таблеткой: CE GPIO14, SCLK GPIO25, I/O GPIO26 (Tasmota называет GPIO25/26 «I2C SDA/SCL»; это не I2C) | шаблон (I2C SDA 640, SCL 608, User на GPIO13/14/33); #14419 (разбор платы) |
| Консоль | UART0 (GPIO1/GPIO3) на разъёме J3, 115 200 Бд | |

Источники:

- Шаблон Tasmota `Sonoff_ZBPro.autoconf` в
  [`tools/fw_SonoffZigbeeBridgePro_cc2652`](https://github.com/arendst/Tasmota/tree/development/tools/fw_SonoffZigbeeBridgePro_cc2652).
  Расшифрован на
  [templates.blakadder.com](https://templates.blakadder.com/sonoff_ZBBridge-P.html).
- Прошивальщик радио Tasmota:
  [`cc2652_flasher.be`](https://github.com/arendst/Tasmota/blob/development/tasmota/berry/zigbee/cc2652_flasher.be)
  и
  [`sonoff_zb_pro_flasher.be`](https://github.com/arendst/Tasmota/blob/development/tasmota/berry/zigbee/sonoff_zb_pro_flasher.be).
- [`platformio_tasmota_env32.ini`](https://github.com/arendst/Tasmota/blob/development/platformio_tasmota_env32.ini)
  Tasmota.
- [Документация Zigbee в Tasmota](https://tasmota.github.io/docs/Zigbee/).
- [Обсуждение Tasmota #14419](https://github.com/arendst/Tasmota/discussions/14419).

Переопределения разводки радио (`board set tx=… rx=… reset=… baud=…`)
применяются при следующей загрузке. Если держать кнопку при старте шлюза,
они игнорируются в этой загрузке. Пины PSRAM там отклоняются.

## Что понадобится
<!-- source: #what-you-need sha256:ef1e776d0a16 -->

- **Адаптер USB–UART на 3,3 В**: CH340, CP210x, FTDI или похожий. Консоль
  веб-прошивальщика тоже их видит.
- Провода Dupont или 5-контактная гребёнка для **J3** (GND, GPIO0, RXD0,
  TXD0, 3V3) внутри корпуса. Проверьте порядок по шелкографии своей платы.
- Компьютер с Python 3 и esptool 5 (`pip install "esptool>=5,<6"`).
  **В esptool 4.x** команды пишутся через подчёркивание: `read_flash`,
  `erase_flash`, `write_flash`.
- Файлы хаба из релиза или из запуска CI (артефакт `zbbp-firmware`, те же
  имена). Веб-прошивальщик перечисляет их без кнопки установки.
  - `zrh-zbbp-<version>-full.bin` — весь образ на 4 MB, пишется по 0x0.
  - Или его части:

    | Файл | Смещение |
    |---|---|
    | `zrh-zbbp-<version>-bootloader.bin` | 0x1000 |
    | `zrh-zbbp-<version>-partitions.bin` | 0x8000 |
    | `zrh-zbbp-<version>-otadata.bin` | 0xE000 |
    | `zrh-safeboot-<version>-zbbp.bin` (updater, только Wi-Fi) | 0x10000 |
    | `zrh-zbbp-<version>-app.bin` (этот же файл — для обновлений) | 0xF0000 |

  Ни загрузчик, ни updater не от HMG-01 Plus: для этой платы они собраны
  под её пины.
- Для радио: `tasmota32-zbbrdgpro.factory.bin` от Tasmota и прошивка
  координатора, обе от Tasmota ([шаг 2](#2-радио)).

Подключение:

- GND адаптера к GND J3;
- TX адаптера к RXD0, RX адаптера к TXD0;
- только для esptool: 3V3 адаптера к 3V3, с отключённым micro-USB
  (ROM-загрузчику нужно немного тока);
- GPIO0 на GND **во время подачи питания**: так запускается ROM-загрузчик
  ESP32. Потом отпустите.

Каждая команда esptool ниже требует такой подачи питания с GPIO0 в низком
уровне (на этой плате нет сброса через DTR/RTS). В командах `PORT` — порт
адаптера.

## 1. Определение и бэкап (ничего не записывается)
<!-- source: #1-identify-and-back-up-nothing-is-written sha256:b5410726d57c -->

```sh
esptool --chip esp32 -p PORT chip-id          # ESP32-D0WD-V3 (revision v3.x)
esptool --chip esp32 -p PORT flash-id         # expect "Detected flash size: 4MB"
```

Прочитайте всю flash ESP32 **дважды** (перед каждым разом — переподача
питания с GPIO0 в низком уровне) и сравните:

```sh
esptool --chip esp32 -p PORT -b 460800 read-flash 0 0x400000 zbbp-esp32-a.bin
esptool --chip esp32 -p PORT -b 460800 read-flash 0 0x400000 zbbp-esp32-b.bin
cmp zbbp-esp32-a.bin zbbp-esp32-b.bin        # Windows: fc /b zbbp-esp32-a.bin zbbp-esp32-b.bin
```

Сохраните `zbbp-esp32-a.bin`: в нём прошивка SONOFF с настройками (пароль
Wi-Fi, привязка eWeLink), это личные данные, никому их не передавайте. Это
путь назад для ESP32.

## 2. Радио
<!-- source: #2-the-radio sha256:69a89fbea092 -->

**Собственной прошивкой радио SONOFF пользоваться нельзя.** Она отвечает по
протоколу MT Z-Stack на 115 200 Бд. В логе Tasmota (#14419) её `SYS_VERSION`
показывает MT 2.7.11 с ревизией сборки 0 («The pre-flashed version is ZNP
2.7.11»). Ни одна опубликованная сборка координатора Z-Stack 3.x.0 не
сообщает ревизию 0, поэтому бэкенд ZNP хаба отвергает её в первой сессии:
«the NCP's Z-Stack reports no build revision (…): a vendor's own radio
firmware, not a Z-Stack 3.x.0 coordinator build; flash one, …».
Пользователи Tasmota также сообщают, что устройства на ней не подключаются.

Радио нужен **координатор Z-Stack 3.x.0, собранный для этого модуля**:
`SonoffZBPro_coord_<date>.hex` от Tasmota. Это сборки
`CC1352P2_CC2652P_launchpad_coordinator` от Koenkk, в которых пин
загрузчика радио возвращён на DIO_8 — тот, что подключён к GPIO22 ESP32.
Возьмите **`SonoffZBPro_coord_20240710.hex`** (20240710 от Koenkk — сборка, с
которой проверен бэкенд ZNP хаба) из
[`tools/fw_SonoffZigbeeBridgePro_cc2652`](https://github.com/arendst/Tasmota/tree/development/tools/fw_SonoffZigbeeBridgePro_cc2652).
PR Tasmota с файлом 20240710 называет его патч загрузчика непроверенным.
Рабочей сообщают сборку 20230507; на хабе она работает с предупреждением
(старше 20240710).

**Не прошивайте непропатченные образы Koenkk.** Они переносят пин загрузчика
на DIO_15, который на этой плате не подключён, и тогда перепрошить радио
можно будет только внешним программатором.

Прошивка радио не входит в релизы хаба. Лицензия TI SDK на бинарники — «без
изменений», а у файлов Tasmota лицензия не указана, поэтому берите их из
первоисточников.

Прошить её можно двумя способами.

**Из хаба** (проще всего; на оборудовании не проверено):

1. Сначала установите хаб ([шаг 3](#3-esp32-lite-редакция-хаба)) и
   настройте его Wi-Fi.
2. В **Settings › Zigbee radio firmware** загрузите
   `SonoffZBPro_coord_20240710.hex`.

Затем хаб:

- переводит радио в его ROM-загрузчик через DIO_8 (GPIO22 в низком уровне).
  Прошивка SONOFF оставляет этот вход включённым: прошивальщик Tasmota и его
  дамп тоже им пользуются;
- до какой-либо записи отклоняет файл, у которого пин загрузчика не DIO_8 с
  низким уровнем, как это делает `check()` в Tasmota;
- записывает файл, сравнивает CRC32 чипа с CRC32 файла и перезапускается на
  новой прошивке.

Прошивка SONOFF не даёт хабу сессии, поэтому бэкапить нечего: страница так и
говорит и спрашивает подтверждения перед записью. Это занимает около минуты.
Если загрузка оборвётся, радио ждёт в своём ROM-загрузчике: загрузите файл
снова. Хаб не читает flash радио, поэтому копию прошивки SONOFF не делает.
Подробности: [lite-edition.md](lite-edition.ru.md#прошивка-радио-из-хаба).

**Через Tasmota**, до хаба. Этот способ ещё и даёт копию прошивки радио
SONOFF (шаг 4):

1. Прошейте Tasmota через J3 (после бэкапа из шага 1):
   `esptool --chip esp32 -p PORT -b 460800 write-flash 0x0 tasmota32-zbbrdgpro.factory.bin`,
   файл с [ota.tasmota.com](http://ota.tasmota.com/tasmota32/release/tasmota32-zbbrdgpro.factory.bin).
2. Включите плату обычным образом, подключитесь к её точке доступа,
   настройте Wi-Fi и откройте её веб-интерфейс.
3. Загрузите `SonoffZBPro_coord_20240710.hex` через **Manage File System**.
4. По желанию сначала сделайте бэкап радио. В **Berry Scripting Console**:
   `import sonoff_zb_pro_flasher as cc`, затем
   `cc.dump_to_file("cc2652-sonoff.bin")` (3 минуты). Затем скачайте этот
   файл: это прошивка радио SONOFF, путь назад для радио.
5. В **Berry Scripting Console**:

   ```berry
   import sonoff_zb_pro_flasher as cc
   cc.load("SonoffZBPro_coord_20240710.hex")
   cc.check()
   cc.flash()
   ```

   Это занимает 5–8 минут. `check()` отклоняет файл, у которого пин
   загрузчика не DIO_8.
6. После этого статус Zigbee в Tasmota должен показать
   `"MajorRel":2,"MinorRel":7` и ревизию 20240710.

Пошагово с картинками:
[NotEnoughTech](https://notenoughtech.com/home-automation/tasmota-on-sonoff-zb-bridge-pro/#flash).
Сеть Zigbee, созданная под Tasmota, остаётся в NV радио: хаб стартует на ней
(`NcpNv`), и сеть сохраняет свой канал, PAN ID и ключ.

## 3. ESP32: lite-редакция хаба
<!-- source: #3-the-esp32-the-hubs-lite-edition sha256:b817d93f57a4 -->

Через J3 с esptool, GPIO0 в низком уровне при подаче питания перед каждой
командой:

```sh
esptool --chip esp32 -p PORT erase-flash
esptool --chip esp32 -p PORT -b 460800 write-flash 0x0 zrh-zbbp-<version>-full.bin
```

Или запишите части:

```sh
esptool --chip esp32 -p PORT -b 460800 write-flash 0x1000 zrh-zbbp-<version>-bootloader.bin \
  0x8000 zrh-zbbp-<version>-partitions.bin 0xE000 zrh-zbbp-<version>-otadata.bin \
  0x10000 zrh-safeboot-<version>-zbbp.bin 0xF0000 zrh-zbbp-<version>-app.bin
```

Стирание удаляет таблицу SONOFF (или Tasmota), настройки и файловую систему.
Хаб стартует с пустыми `nvs` и `hubdata` и при первой загрузке создаёт свой
API-токен и данные.

Веб-прошивальщик эту плату не устанавливает. Он перечисляет файлы релиза и
эти шаги; его консоль (115 200 Бд) работает с адаптером.

**Раскладка flash:** таблица safeboot для lite, как на HMG-01 Plus
([hmg01-plus.md](hmg01-plus.ru.md#раскладка-flash)):

| Раздел | Смещение | Размер |
|---|---|---|
| bootloader | 0x1000 | |
| таблица разделов | 0x8000 | 4 KiB |
| `nvs` | 0x9000 | 20 KiB |
| `otadata` | 0xE000 | 8 KiB |
| `safeboot` (updater) | 0x10000 | 896 KiB |
| `app` (`ota_0`) | 0xF0000 | 2 880 KiB |
| `hubdata` | 0x3C0000 | 256 KiB |

**Обновления** приходят по Wi-Fi, без адаптера:

- **Settings › Firmware** в веб-интерфейсе;
- сущность обновления в Home Assistant;
- `safeboot` в консоли.

Хаб перезагружается в свой updater (на этой плате только Wi-Fi). Updater
устанавливает приложение `zrh-zbbp` из подписанного релиза или загруженный
файл приложения. Образы lite (`zrh-lite-*`: без поддержки PSRAM, пины HMG-01
Plus) он отклоняет; updater HMG-01 Plus так же отклоняет `zrh-zbbp`.
Восстановление: шесть быстрых сбросов подряд загружают updater, а полный
образ через J3 устанавливает всё заново.

## 4. Первая загрузка
<!-- source: #4-first-boot sha256:01c0c84c79a6 -->

Уберите провод GPIO0 **и 3V3 адаптера**, оставьте его RX/TX/GND, подайте
питание на плату через **micro-USB** (блок 5 В на 1 А или больше) и откройте
порт адаптера на 115 200 Бд. Выход 3,3 В адаптера USB–UART не вытянет Wi-Fi
ESP32: калибровка радио и пики передачи берут несколько сотен мА, и плата
сбрасывается в момент старта Wi-Fi (`phy_init: phy_version …` последней
строкой, затем `rst:0x1 (POWERON_RESET)`; updater, который тоже запускает
Wi-Fi, сбрасывается так же). После шести таких сбросов подряд вместо хаба
стартует updater; при питании от micro-USB он снова загружает хаб через 10
минут без клиента или сразу по кнопке **Boot** на его странице. С 0.6.0
такой старт не проходит тест PSRAM: путь назад — в разделе [Известные
проблемы](#известные-проблемы). Ожидайте:

```text
zrh-gateway … on SONOFF Zigbee Bridge Pro, reset: power-on
app zrh-zbbp-<version> (ESP-IDF v5.5.6), chip model 1 package … rev v3.x, 2 cores, …
memory mode psram (… KiB PSRAM; the board has 2048 KiB)
flash 4096 KiB, table Ok(Lite), running app @0x0F0000, boot app @0x0F0000
NCP UART1: tx 19 rx 23 at 115200 Bd, no flow control
hub: application started on the ZNP backend
```

Затем:

```text
info     firmware, memory, partitions, straps, hub status
board    the pins in use (buzzer: GPIO4 held low (silent))
net      Wi-Fi state
hub      the ZNP session, Zigbee network, devices, store
ncp bsl  the radio's ROM bootloader: chip ID, flash (352 KiB), IEEE (read only)
token    the API token for the web UI and Home Assistant
```

Wi-Fi: выполните `wifi set <ssid> <password>`, или через 30 с без сети хаб
откроет точку доступа для настройки `zrh-zbbridge-pro-XXXX`. Подключитесь к
ней с телефона (он предложит войти в сеть и откроет страницу; иначе
откройте `http://192.168.71.1/`), выберите сеть и, когда страница попросит,
держите кнопку (S1) 3–10 с, пока синий светодиод не начнёт мигать часто,
затем отпустите; короткое нажатие вместо этого открывает подключение
устройств. Затем страница показывает адрес хаба и
`http://zrh-zbbridge-pro-xxxx.local/`. Откройте его и получите API-токен
кнопкой хаба: нажмите **Get the token with the hub's button** в запросе
токена и в течение минуты подержите S1 3–10 с; страница заберёт токен сама
(из браузера в подсети хаба; браузер из другого VLAN получит `forbidden`).
`token` в консоли тоже его печатает. Затем добавьте хаб в Home Assistant.

**Что проверить сначала**, по порядку:

1. **Лог загрузки.** Плата названа, паники нет, причина сброса — `power-on`,
   и `table Ok(Lite)`. «image requires chip rev» значит, что чип старше
   ревизии 3; сообщите об этом.
2. **PSRAM.** Ищите `memory mode psram` примерно с 2 MB PSRAM, а в `info` —
   строку PSRAM.
   - `memory mode no-psram (0 KiB PSRAM; the board has 2048 KiB)` значит, что
     PSRAM не найдена на GPIO18/GPIO5. Тогда хаб не запускается; консоль
     объясняет почему. Пришлите первые строки лога загрузки (сообщения
     `esp_psram` от ESP-IDF).
3. **Радио на ZNP.** `hub` показывает сессию ZNP с Z-Stack 3.x.0 и сборкой
   20240710; карточка Network в веб-интерфейсе тоже это показывает.
   - «reports no build revision» значит, что на радио всё ещё прошивка
     SONOFF: прошейте его из **Settings › Zigbee radio firmware**
     ([шаг 2](#2-радио)).
   - Ответа нет совсем: выполните `ncp bsl`. Если есть ID чипа, проводка и
     линия загрузчика в порядке, а проблема в прошивке.
4. **Wi-Fi и веб-интерфейс.** `net` показывает поднятую станцию с адресом или
   точку доступа для настройки, если сеть не задана.
5. **Светодиод и кнопка.**
   - Синий светодиод показывает состояние хаба; зелёный остаётся выключенным.
   - Короткое нажатие S1 открывает подключение (`button: pressed …` в логе).
   - Удержание S1 при подаче питания игнорирует переопределения платы.
   - Зуммер молчит.
6. **Updater.** Выполните `safeboot` в консоли: updater поднимается на Wi-Fi
   со страницей по адресу `http://<address>/`, затем перезагружается в хаб.
   С 0.6.0 эта перезагрузка не проходит тест PSRAM ([Известные
   проблемы](#известные-проблемы)); с исправлением лог загрузки показывает
   `zbbp_psram:` и `SPI SRAM memory test OK`.

## Известные проблемы
<!-- source: #known-issues sha256:4cecb6da2e40 -->

### 0.6.0: PSRAM сбоит после программного сброса
<!-- source: #060-the-psram-fails-after-a-software-reset sha256:540dc356e4a5 -->

Замечено на экземпляре с `zrh-zbbp` 0.6.0 и его updater 0.1.1. После каждого
включения питания хаб проходил тест памяти PSRAM от ESP-IDF
(`esp_psram: SPI SRAM memory test OK`). Запущенный updater через программный
сброс (после 10 минут без клиента, всё это время с поднятым Wi-Fi), тот же
образ находил чип, но не проходил тест:

```text
rst:0xc (SW_CPU_RESET),boot:0x13 (SPI_FAST_FLASH_BOOT)
…
I (1134) esp_psram: Found 2MB PSRAM device
E (1591) esp_psram: SPI SRAM memory test fail. 65536/65536 writes failed, first @ 3F800000
E (1592) cpu_start: External RAM failed memory test!
abort() was called at PC 0x402844ff on core 0
```

Затем загрузчик считает пробный запуск образа неудачным и снова запускает
updater: `hub firmware Some("zrh-zbbp-0.6.0") (Aborted), plan Upload: 0.6.0
did not confirm itself`.

Что известно:

- Программный сброс не выключает питание PSRAM, а драйвер PSRAM в ESP-IDF
  v5.5.1 для классического ESP32 никогда не сбрасывает чип. Он отправляет
  «exit quad mode», читает ID в режиме SPI, входит в режим quad и
  настраивает кеш (`components/esp_psram/esp32/esp_psram_impl_quad.c`,
  `esp_psram_impl_enable`). Его драйверы для ESP32-S2/S3 ещё и сбрасывают
  чип (0x66, 0x99) перед входом в режим quad. Чип ответил свой ID в режиме
  SPI и всё равно не прошёл ни одного обращения в режиме quad. Чип, просто
  оставшийся в режиме quad, — не причина: драйвер выходит из режима quad
  перед чтением ID.
- Updater 0.6.0 никогда не трогал пины PSRAM: её chip select (GPIO18, без
  подтяжки при сбросе) болтался, пока работал updater.
- Любой выход из updater заканчивается программным сбросом: **Boot**,
  **Install from GitHub**, загрузка файла и его собственный запуск хаба
  через 10 минут. Так же — `restart` и `safeboot` хаба. Пока ни один лог не
  показывает, чтобы хаб перезапускался сам; считайте, что `restart` тоже
  затронут. Известно, что чип очищает только переподача питания.

**Восстановление**, пока на плате нет исправления: выберите слот хаба через
J3, затем переподайте питание на плату. Приложение по 0xF0000, `nvs` и
`hubdata` остаются как есть.

1. Скачайте `zrh-zbbp-0.6.0-otadata.bin` из релиза 0.6.0. Это `otadata`
   установки по USB (8 KiB): его первый сектор выбирает `ota_0`, слот хаба
   (последовательность 1, действителен, поэтому без пробного режима), второй
   пустой. Он заменяет прерванную запись, которую загрузчик пропускает (без
   другой записи он запускает updater).
2. Подключите J3, как для установки: micro-USB отключён, 3V3 адаптера
   подключён, GPIO0 на GND во время подачи питания.
3. Запишите его:

   ```sh
   esptool --chip esp32 -p PORT write-flash 0xE000 zrh-zbbp-0.6.0-otadata.bin
   ```

4. Отключите 3V3 адаптера и провод GPIO0 (RX, TX и GND оставьте для лога),
   затем подключите micro-USB. Загрузчик загрузит приложение по 0xF0000 без
   `Defaulting to factory image`, а лог покажет
   `esp_psram: SPI SRAM memory test OK`.

Пока исправление не установлено, перезапускайте плату только отключением
питания: никаких `restart`, `safeboot` и кнопок updater. Перед повторным
отключением дайте хабу поработать не меньше 10 с: шесть более быстрых
перезапусков подряд запускают updater. Если хаб раз за разом перезапускается
на `External RAM failed memory test!` (действительный образ после abort
загружается снова), отключите micro-USB и подключите обратно. Если updater
поднимается с «did not confirm itself», повторите восстановление.

**Исправление** (после 0.6.0):

- Хаб сбрасывает чип PSRAM при каждой загрузке между двумя прогонами
  инициализации ESP-IDF: «exit quad mode» (0xF5 в режиме quad), затем reset
  enable и reset (0x66, 0x99) в режиме SPI, как это делает драйвер ESP-IDF
  для ESP32-S3 (`firmware/zbbp/components/zbbp_psram`). Запись и обратное
  чтение четырёх 32-байтовых блоков в режиме quad до и после сброса идут в
  лог (`zbbp_psram:`); решает по-прежнему тест памяти ESP-IDF.
- Если тест памяти всё же не пройден, следующая загрузка образа в течение
  нескольких секунд (действительный образ перезапускается после abort)
  оставляет PSRAM выключенной, а не останавливается на тесте снова: консоль
  и страница «PSRAM not detected» для этой загрузки; переподача питания
  возвращает PSRAM.
- Updater (0.1.2 и новее) держит chip select PSRAM в высоком уровне, а её
  тактовую — в низком с первых инструкций; уровни сохраняются через его
  программный сброс, пока инициализация хаба не заберёт пины.

Исправление попадает в хаб как обновление приложения. Для части updater
нужно записать updater через J3 (`zrh-safeboot-0.1.2-zbbp.bin` или новее по
0x10000; обновление приложения оставляет updater как есть).

## Возврат к исходной прошивке
<!-- source: #back-to-the-original-firmware sha256:5d068a895392 -->

```sh
esptool --chip esp32 -p PORT -b 460800 write-flash 0x0 zbbp-esp32-a.bin
```

Делайте это через J3, с GPIO0 в низком уровне при подаче питания. Прошивка
SONOFF для ESP32 ожидает прошивку радио SONOFF. Перед этим загрузите бэкап
радио из [шага 2](#2-радио) (`cc2652-sonoff.bin`, образ всей flash с
загрузчиком SONOFF на DIO_8) в **Settings › Zigbee radio firmware** хаба, или
верните его через `cc2652_flasher` в Tasmota, или оставьте радио на Z-Stack
для Tasmota, ZHA или Zigbee2MQTT.
