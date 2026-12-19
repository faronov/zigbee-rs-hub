[English](lilygo-t-eth.md) | **Русский**
<!-- source: lilygo-t-eth.md sha256:e3b0c44298fc -->

# Серия LilyGO T-ETH: установка хаба
<!-- source: #lilygo-t-eth-series-installing-the-hub sha256:d2b05162860b -->

**Состояние: на оборудовании не проверено.** Ни одна плата серии ещё не
запускала хаб. Ни на одной нет радио Zigbee: к гребёнке платы вы
подключаете внешний **модуль CC2652** с **координатором Z-Stack 3.x.0
ZNP**. Для каждой платы на этой странице указаны Ethernet, память и
занятые пины, а также **рекомендуемое подключение** модуля от хаба. Файлы
плат в `boards/boards/lilygo/` содержат те же пины с источниками.

| Плата | Модуль | Flash / PSRAM | Ethernet | Board id | Образ хаба |
|---|---|---|---|---|---|
| [T-ETH-Lite ESP32](#t-eth-lite-esp32) | ESP32-WROVER-E | 16 МБ / 8 МБ quad | RTL8201 (RMII), PoE-модуль | `t-eth-lite` | `zrh-teth` (сборка CI, не выпущен) |
| [T-Internet-POE](#t-internet-poe) | ESP32-WROOM-32E | 4 МБ / нет | LAN8720 (RMII), PoE | `t-internet-poe` | `zrh-tipoe` (сборка CI, не выпущен) |
| [T-POE-Pro](#t-poe-pro) | ESP32-WROVER-E | 16 МБ / 8 МБ quad | LAN8720 (RMII, такт с GPIO0), PoE | `t-poe-pro` | пока нет |
| [T-Internet-COM](#t-internet-com) | ESP32-WROVER | 16 МБ / 8 МБ quad | LAN8720 (RMII, такт с GPIO0) | `t-internet-com` | пока нет |
| [T-ETH-Lite ESP32-S3](#t-eth-lite-esp32-s3) | ESP32-S3-WROOM-1 N16R8 | 16 МБ / 8 МБ octal | W5500 (SPI), PoE-модуль | `t-eth-lite-s3` | нет: нет драйвера W5500 |
| [T-ETH-ELite](#t-eth-elite) | ESP32-S3-WROOM-1 N16R8 | 16 МБ / 8 МБ octal | W5500 (SPI), PoE | `t-eth-elite` | нет: нет драйвера W5500 |

Две платы на ESP32-S3 ждут драйвера W5500 в прошивке шлюза
([#368](https://github.com/faronov/zigbee-rs-hub/issues/368)). У T-POE-Pro и
T-Internet-COM нет свободных выходов вне линий TFT / TF, поэтому их
подключение занимает этот интерфейс; образ они получат, когда
подключение подтвердят на экземпляре.

## Рекомендуемое подключение: правила
<!-- source: #the-recommended-wiring-the-rules sha256:06f55f9ca308 -->

- **Только пины гребёнки**, ни одного пина Ethernet (данные RMII
  GPIO19/21/22/25/26/27, MDC, MDIO, такт, питание или сброс PHY; SPI, INT
  и RST у W5500), PSRAM (GPIO16/17 у WROVER; GPIO33–37 у octal PSRAM S3),
  TF-карты, светодиодов и кнопок.
- **Сброс и BSL — выходы не на strapping-пинах** (ESP32: 0, 2, 5, 12, 15;
  S3: 0, 3, 45, 46) и не на пинах ESP32 с подтяжкой вниз при сбросе
  (GPIO2, 4, 12): пока хост перезагружается, они висят в воздухе, и радио
  продолжает работать.
- **Подтяжки.** nRESET модуля и его пин загрузчика DIO_15 активны низким
  уровнем. Поставьте **подтяжки 10 кОм к 3V3** на оба у модуля, если их
  нет на самом модуле: пока пины хоста висят в воздухе во время его сброса
  (и в его загрузчике ROM), nRESET остаётся отпущенным, а DIO_15 высоким,
  и радио не сбрасывается и не уходит в загрузчик.
- **RX может быть пином только на вход** (ESP32 GPIO34–39): его ведёт
  модуль.
- Питайте модуль от **3V3**, никогда не от 5 В; модуль на 20 дБм
  (CC2652P) при передаче потребляет больше 100 мА: короткие провода и
  10–100 мкФ у его VCC.

UART работает на **115 200 бод без управления потоком**. Обновление радио
из хаба ([ниже](#прошивка-радио)) записывает только образы, у которых вход
в загрузчик — **DIO_15, активный низкий**.

## Подключение по платам
<!-- source: #wiring-per-board sha256:4ae654bca011 -->

### T-ETH-Lite ESP32
<!-- source: #t-eth-lite-esp32 sha256:2b77b848161e -->

ESP32-WROVER-E, RTL8201 по адресу PHY 0 (питание и генератор 50 МГц от
GPIO12, такт на GPIO0, MDC 23, MDIO 18), TF-карта (CS 5, MOSI 13, SCLK 14,
MISO 34), кнопки BOOT (GPIO0, он же такт Ethernet) и RESET, без микросхемы
USB-UART (UART0 на контактах TXD/RXD). Свободные пины гребёнки: 4, 32, 33
(выходы), 35, 36, 39 (входы; на шелкографии GPIO36 подписан «IO39», а
GPIO39 — «IO38») и strapping-пины 2 и 15.

| Модуль CC2652 | T-ETH-Lite ESP32 | Контакт гребёнки |
|---|---|---|
| RX (DIO_12 в сборках Koenkk) | GPIO4 (TX UART1) | левая гребёнка, «04» |
| TX (DIO_13 в сборках Koenkk) | GPIO35 (RX UART1, только вход) | правая гребёнка, «35» |
| nRESET (подтяжка 10 кОм) | GPIO33 | левая гребёнка, «33» |
| DIO_15, BSL (подтяжка 10 кОм) | GPIO32 | левая гребёнка, «32» |
| VCC / GND | 3V3 / GND | |

Текущее подключение XZG для этой платы (RX 33, TX 4, RST 14, BSL 13, от
его автора) сажает сброс и BSL радио на SCLK и MOSI TF-карты; это
оставляет карту рабочей. Образ хаба —
[`zrh-teth`](#t-eth-lite-esp32-zrh-teth).

### T-Internet-POE
<!-- source: #t-internet-poe sha256:0fd701ca190f -->

ESP32-WROOM-32E (4 МБ, без PSRAM), LAN8720 по адресу PHY 0 (такт с
GPIO17, сброс/питание GPIO5, MDC 23, MDIO 18), PoE, TF-карта (MISO 2, CS
13, SCLK 14, MOSI 15), гребёнка 2×8 (GPIO36, 39, 34, 35, 32, 33, 4, 16,
12, 2, 14, 15, 3V3, GND) и разъём прошивки (EN, IO0, U0TXD, U0RXD).
Подключение — это UART, отмеченный на схеме LilyGO (GPIO4 U1TXD, GPIO36
U1RXD), со сбросом и BSL как у «LilyZig» в XZG: шилд LilyZig от ZigStar
подключён так же.

| Модуль CC2652 | T-Internet-POE | Гребёнка |
|---|---|---|
| RX | GPIO4 (TX UART1) | 2×8, «IO4» |
| TX | GPIO36 (RX UART1, только вход) | 2×8, «IO36» |
| nRESET (подтяжка 10 кОм) | GPIO16 | 2×8, «IO16» |
| DIO_15, BSL (подтяжка 10 кОм) | GPIO32 | 2×8, «IO32» |
| VCC / GND | 3V3 / GND | 2×8 |

Её образ — [`zrh-tipoe`](#t-internet-poe-zrh-tipoe).

### T-POE-Pro
<!-- source: #t-poe-pro sha256:0c1a6e2d41c8 -->

ESP32-WROVER-E, LAN8720 по адресу PHY 0 (такт с GPIO0, сброс GPIO5), PoE,
мост USB CP2104 с автосбросом, два изолированных порта RS485 (GPIO32/33),
разъём TFT/тачскрина (SPI GPIO12/13/14, CS TFT 15, DC 2, CS тача 4),
GPIO35 на контроле резервного питания. Все свободные выходы — на разъёме
TFT: **с радио TFT не ставится.**

| Модуль CC2652 | T-POE-Pro | Разъём |
|---|---|---|
| RX | GPIO4 (TX UART1) | разъём TFT, CS тача |
| TX | GPIO15 (RX UART1; MTDO, при сбросе подтянут вверх, как свободный TX модуля) | разъём TFT, CS TFT |
| nRESET (подтяжка 10 кОм) | GPIO14 | разъём TFT, SPI CLK |
| DIO_15, BSL (подтяжка 10 кОм) | GPIO13 | разъём TFT, данные SPI |
| VCC / GND | 3V3 / GND | разъём TFT |

### T-Internet-COM
<!-- source: #t-internet-com sha256:4588e12c594c -->

ESP32-WROVER, LAN8720 по адресу PHY 0 (такт с GPIO0, сброс GPIO4), слот
mini-PCIe для LTE-модема (TX 33, RX 35, PWRKEY 32), TF-карта (MISO 2, CS
13, SCLK 14, MOSI 15), светодиод WS2812 на GPIO12. Гребёнка 2×15 выводит
только 3V3, GND и четыре линии TF-карты: **с радио TF-карта не работает.**

| Модуль CC2652 | T-Internet-COM | Гребёнка H1 |
|---|---|---|
| RX | GPIO2 (TX UART1; ведёт ESP32, при сбросе низкий для загрузчика ROM) | «GPIO2/MISO» |
| TX | GPIO15 (RX UART1; MTDO, при сбросе подтянут вверх, как свободный TX модуля) | «GPIO15/MOSI» |
| nRESET (подтяжка 10 кОм) | GPIO14 | «GPIO14/CLK» |
| DIO_15, BSL (подтяжка 10 кОм) | GPIO13 | «GPIO13/CS» |
| VCC / GND | 3V3 / GND | H1 |

### T-ETH-Lite ESP32-S3
<!-- source: #t-eth-lite-esp32-s3 sha256:9c1312d7adf4 -->

ESP32-S3-WROOM-1 N16R8, W5500 (SCLK 10, MOSI 12, MISO 11, CS 9, INT 13,
RST 14), TF-карта (MISO 5, MOSI 6, SCLK 7, CS 42), кнопки BOOT и RESET,
UART0 на TXD/RXD (GPIO43/44), USB на GPIO19/20. На распиновке LilyGO
GPIO17/18 подписаны «U1 TXD / U1 RXD».

| Модуль CC2652 | T-ETH-Lite ESP32-S3 | Контакт гребёнки |
|---|---|---|
| RX | GPIO17 (TX UART1) | левая гребёнка, «17» |
| TX | GPIO18 (RX UART1) | левая гребёнка, «18» |
| nRESET (подтяжка 10 кОм) | GPIO16 | левая гребёнка, «16» |
| DIO_15, BSL (подтяжка 10 кОм) | GPIO15 | левая гребёнка, «15» |
| VCC / GND | 3V3 / GND | |

### T-ETH-ELite
<!-- source: #t-eth-elite sha256:015f0f3a2fc2 -->

ESP32-S3-WROOM-1 N16R8, W5500 (SCLK 48, MOSI 21, MISO 47, CS 45, INT 14;
его RSTn не управляется: R11 не установлен), PoE, TF-карта на SPI
гребёнки (MISO 9, SCLK 10, MOSI 11, CS 12), зелёный светодиод на GPIO38,
кнопки BOOT и EN и 40-контактная гребёнка J1 в стиле Raspberry Pi для
шилдов LilyGO (LoRa, LTE, GPS). Модуль ставится на J1 вместо шилда, на
пины, которые шилды занимают, только когда установлены:

| Модуль CC2652 | T-ETH-ELite | Контакт J1 |
|---|---|---|
| RX | GPIO4 (TX UART1) | 38 |
| TX | GPIO13 (RX UART1; на схеме LilyGO эта цепь названа «RADIO RX») | 40 |
| nRESET (подтяжка 10 кОм) | GPIO5 | 36 |
| DIO_15, BSL (подтяжка 10 кОм) | GPIO15 | 32 |
| VCC / GND | 3V3 / GND | 1 или 17 / 34 или 39 |

## Прошивка радио
<!-- source: #the-radios-firmware sha256:03041b0627ce -->

Хабу нужен **координатор Z-Stack 3.x.0 ZNP** на модуле (сборка Koenkk
20240710 или новее; более старая сборка 3.x.0 работает с
предупреждением, прошивка без номера сборки отклоняется:
[znp-backend.md](znp-backend.ru.md)). Хороший выбор — модуль CC2652P с
усилителем на 20 дБм, например Ebyte **E72-2G4M20S1E**, со сборкой Koenkk
для модулей CC2652P (`CC1352P2_CC2652P_other`); модули CC2652R, CC2652RB
и CC2652P7 работают со своей сборкой Koenkk. Пины UART модуля смотрите в
его документации.

- **До подключения:** прошейте модуль через его собственный
  USB-UART-адаптер прошивальщиком TI (`cc2538-bsl.py`, ZigStar GW Multi
  tool), удерживая DIO_15 низким во время сброса.
- **Из хаба** (на этих платах не проверено): **Settings › Zigbee radio
  firmware** записывает `.hex` Z-Stack (или `.bin` всей flash) через
  загрузчик ROM радио, сохраняя и восстанавливая сеть; образ, у которого
  пин загрузчика не DIO_15 с активным низким уровнем, хаб отклоняет,
  поэтому сборка для другого пина не может отрезать радио от загрузчика.
  `ncp bsl` в консоли читает ID чипа, размер flash и IEEE-адрес через
  загрузчик (только чтение)
  ([lite-edition.md](lite-edition.ru.md#прошивка-радио-из-хаба)).

## T-ETH-Lite ESP32: `zrh-teth`
<!-- source: #t-eth-lite-esp32-zrh-teth sha256:cdc2ebe3c692 -->

`zrh-teth` (`firmware/teth`) — прошивка шлюза только с **бэкендом ZNP**
lite-редакции ([lite-edition.md](lite-edition.ru.md)), с возможностями
`zrh-gw90` (слоты банков полного каталога и веб-инструменты, хранилище
образов Zigbee OTA) на **16-мегабайтной safeboot-таблице** классических
шлюзов ESP32 (`firmware/gw90/partitions.csv`: updater в `factory`, один
слот приложения 6 МиБ, `hubdata` 8 МиБ), собранный **с поддержкой PSRAM**:
PSRAM модуля WROVER-E даёт ему лимиты профиля PSRAM (как у `zrh-zbbp`) и
встроенные примеры определений. Нет MQTT и TLS: обновления идут через
его updater (`zrh-safeboot` с feature `board-teth`). Имя хоста и точка
доступа настройки — `zrh-t-eth-lite-xxxx`.

**Где взять:** в запуске CI пулл-реквеста или `main`, артефакт
**`teth-firmware`**: `zrh-teth-full.bin` (вся flash 16 МБ, по адресу 0x0),
его части (`bootloader-teth.bin` 0x1000, `partitions-teth.bin` 0x8000,
`otadata-teth.bin` 0xE000, `zrh-safeboot-teth.bin` 0x10000,
`zrh-teth-app.bin` 0x200000, он же файл для обновления через updater),
`zrh-teth.elf` и отчёт о размере.

**Установка** через USB-UART-адаптер на 3,3 В и esptool 5 (в esptool 4.x
команды пишутся через подчёркивание): 5V адаптера → 5V IN (не
подключайте, когда плату питает PoE-модуль), GND → GND, RX → TXD (GPIO1),
TX → RXD (GPIO3). **Не подключайте DTR адаптера к IO0** или отключите его
после прошивки: IO0 — вход тактового сигнала 50 МГц для Ethernet, и линия
DTR с высоким уровнем ломает Ethernet. Без DTR/RTS запускайте загрузчик
ROM вручную: **зажмите BOOT, нажмите и отпустите RESET, отпустите BOOT** —
перед каждой командой esptool.

```sh
esptool --chip esp32 -p PORT erase-flash
esptool --chip esp32 -p PORT -b 460800 write-flash 0x0 zrh-teth-full.bin
```

После записи нажмите RESET. Образ отказывается работать на ESP32 ревизии
ниже 3 (каждый WROVER-E — это D0WD-V3).

**Первая загрузка.** Откройте консоль на адаптере на 115 200 8N1 и
нажмите RESET. Ожидайте строки вроде:

```text
zrh-gateway … on LilyGO T-ETH-Lite ESP32 (untested), reset: power-on
memory mode psram (… KiB PSRAM; the board has 8192 KiB)
flash 16384 KiB, table Ok(Safeboot16), running app @0x200000, boot app @0x200000
GPIO12 (MTDI) selects the flash/PSRAM voltage at reset (no eFuse override): the Ethernet PHY's power, …
NCP UART1: tx 4 rx 35 at 115200 Bd, no flow control
hub: application started on the ZNP backend (115200 Bd)
ethernet: up …
```

Дальше `info`, `board`, `net`, `hub`, `ncp bsl`, `mem`, `stacks` и
`token` (API-токен для веб-интерфейса и Home Assistant), как на HMG-01
Plus ([hmg01-plus.md](hmg01-plus.ru.md#4-первая-загрузка)).

**Нет кнопки и светодиода.** BOOT — это GPIO0, вход тактового сигнала
Ethernet, а три светодиода (Power, LINK, ACT) принадлежат питанию и PHY
(LINK не горит при адресе PHY 0, это заметка LilyGO). Шаги, где нужна
кнопка хаба, делаются из консоли: `setup confirm` — для изменения через
точку доступа настройки, `link confirm` (или `token`) — для **Get the
token with the hub's button** в веб-интерфейсе; подключение устройств — из
веб-интерфейса или Home Assistant.

**Сеть.** Сначала Ethernet (DHCP). Без кабеля: `wifi set <ssid>
<password>` в консоли. Без того и другого через 30 с после загрузки хаб
открывает точку доступа настройки `zrh-t-eth-lite-XXXX`
([setup.md](setup.ru.md)).

**PoE.** PoE-модуль LilyGO (IEEE 802.3af, Class 0; его модуль на 5 В —
DP9900M) вставляется в PoE-разъём платы; хабу для этого ничего не нужно.
При питании от PoE подключайте у USB-UART-адаптера только GND, TXD и RXD
(не 5 В), а модуль CC2652 держите на 3V3 платы. Не трогайте PoE-модуль под
напряжением (маркировка LilyGO).

**GPIO12, страп напряжения flash.** GPIO12 (MTDI) включает RTL8201 и его
генератор 50 МГц. Это же страп напряжения flash у ESP32: **высокий
уровень при сбросе выбирает 1,8 В** для flash и PSRAM, а у WROVER-E они
рассчитаны на 3,3 В. Плата держит GPIO12 низким при сбросе (генератор, а
с ним и тактовый сигнал на GPIO0, выключен, поэтому ESP32 загружается
нормально), а хаб выставляет его высоким только при запуске Ethernet,
после загрузки. GPIO12 — один из RTC-пинов ESP32: его подтяжки вверх и
вниз — биты регистра RTC IO, которые переживают сбросы сторожевых
таймеров и программный перезапуск. Поэтому хаб и его updater никогда не
включают на нём подтяжку вверх (настраивают его как выход с выключенной
подтяжкой вверх и включённой подтяжкой вниз) и в начале каждой загрузки
снова подтягивают его вниз: после любого сброса PHY остаётся выключенным,
а MTDI читается низким до запуска Ethernet. Отчёт при загрузке
показывает, решает ли страп («no eFuse override») или eFuse. **Никогда не
ставьте подтяжку вверх на GPIO12.** Если экземпляр когда-нибудь не
загрузится после просадки питания или сброса сторожевого таймера с
включённым PHY, прожиг eFuse напряжения flash на 3,3 В (`espefuse
set-flash-voltage 3.3V`) делает страп неважным; это необратимо и годится
только для flash на 3,3 В (как у WROVER-E).

**Обновления.** **Settings › Firmware**: хаб перезагружается в updater
(слот `factory`), который устанавливает загруженный `zrh-teth-…-app.bin` и
запускает его на пробу ([safeboot.md](safeboot.ru.md)). Он принимает
только образы `zrh-teth-` для 16 МБ. Онлайн-обновлений нет, пока
`zrh-teth` не выпущен.

**Размер.** Задание CI `teth` собирает приложение и его updater и
проверяет их: приложение в слоте 6 МиБ, updater в своём слоте 1 984 КиБ и
его статическая RAM, стеки, отсутствие compare-and-set S32C1I в коде Rust
(куча Rust — в PSRAM).

## T-Internet-POE: `zrh-tipoe`
<!-- source: #t-internet-poe-zrh-tipoe sha256:9abacaed5641 -->

`zrh-tipoe` (`firmware/tipoe`) — это `zrh-lite-znp`, ZNP-образ
lite-редакции для плат на 4 МБ без PSRAM, на профиле этой платы: линии
Ethernet и радио как у HMG-01 Plus (дизайн UZG-01), без его светодиода,
кнопки и переключателя UART — на T-Internet-POE это TF-карта и свободные
пины гребёнки. Safeboot-таблица lite-редакции
(`firmware/lite/partitions-safeboot.csv`: updater в `factory`, один слот
приложения 2 880 КиБ, `hubdata` 256 КиБ), без MQTT и TLS, обновления через
его updater (`zrh-safeboot` с `board-tipoe`). Имя хоста и точка доступа
настройки — `zrh-t-internet-poe-xxxx`. CI собирает его в задании `lite`;
артефакт **`tipoe-firmware`** содержит `zrh-tipoe-full.bin` (вся flash
4 МБ, по адресу 0x0) и части (`bootloader-tipoe.bin` 0x1000,
`partitions-tipoe.bin` 0x8000, `otadata-tipoe.bin` 0xE000,
`zrh-safeboot-tipoe.bin` 0x10000, `zrh-tipoe-app.bin` 0xF0000).

Устанавливайте через разъём прошивки (EN, IO0, U0TXD, U0RXD)
USB-UART-адаптером, удерживая IO0 низким во время сброса, как на
T-ETH-Lite: `esptool --chip esp32 -p PORT erase-flash`, затем `write-flash
0x0 zrh-tipoe-full.bin`. На плате нет кнопки и светодиода для хаба:
кнопку заменяют `setup confirm` и `link confirm` в консоли.

## Вопросы для первого запуска
<!-- source: #questions-for-the-first-run sha256:d9c56ea46ea2 -->

- Поднимается ли Ethernet после включения питания и после программного
  перезапуска (RTL8201 у T-ETH-Lite с питанием на GPIO12; LAN8720 у
  T-Internet-POE с тактом с GPIO17)? Показывает ли `net` линк и адрес?
- T-ETH-Lite: что пишет отчёт при загрузке — решает страп VDD_SDIO или
  eFuse? Грузится ли плата после сброса с работающим Ethernet (кнопка
  RESET, сброс сторожевого таймера)? Находит ли хаб PSRAM (`memory mode
  psram`)?
- Запускается ли сессия ZNP, и достаёт ли `ncp bsl` до загрузчика модуля
  по рекомендуемым линиям? Продолжает ли радио работать во время сброса
  хоста с установленными подтяжками?
- Проходит ли обновление радио из хаба целиком и обновление через updater
  по Ethernet?
- С PoE: грузится и работает ли плата только от PoE?

## Источники
<!-- source: #sources sha256:269f8fd88b97 -->

- Xinyuan-LilyGO/LilyGO-T-ETH-Series (коммит 060292e3):
  `examples/*/utilities.h` (пины Ethernet, TF-карты, светодиодов, модема и
  шилдов каждой платы), `esphome/*.yaml` (Ethernet T-ETH-Lite, T-ETH-Lite
  S3 и T-ETH-ELite) и `README.md` (модули, flash, PSRAM, подключение
  USB2TTL, IO0 как вход такта у T-ETH-Lite, негорящий LINK).
- Xinyuan-LilyGO/LilyGO-T-ETH-Series (коммит 499e2918): `schematic/`
  `T-ETH-Lite-ESP32.pdf`, `T-ETH-Lite-ESP32S3.pdf`, `T-ETH-ELite.pdf`,
  `T-Internet-POE V2.pdf`, `T_POE_Pro(Final).pdf`: пины гребёнок,
  светодиоды, кнопки, питание и сброс PHY.
- Xinyuan-LilyGO/T-Internet-COM (коммит f53f1c54): `Schematic/LAN8720.pdf`
  (его гребёнка 2×15).
- Xinyuan-LilyGO/documentation (коммит 1f254ccc): изображения распиновки
  T-ETH-Lite и T-ETH-Lite S3.
- xyzroe/XZG `src/const/hw.cpp` (коммит dd742192): плата «LilyZig»
  (T-Internet-POE с шилдом CC2652 от ZigStar: TX 4, RX 36, сброс 16, BSL
  32). Подключение T-ETH-Lite ESP32 в XZG получено от xyzroe напрямую; в
  опубликованных коммитах XZG его нет.
- Сборки координатора Z-Stack от Koenkk: вход в загрузчик на DIO_15,
  активный низкий.
