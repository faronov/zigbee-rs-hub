[English](hmg01-plus.md) | **Русский**
<!-- source: hmg01-plus.md sha256:e3b0c44298fc -->

# HamGeek HMG-01 Plus: установка lite-редакции
<!-- source: #hamgeek-hmg-01-plus-installing-the-lite-edition sha256:4ffea78fef5f -->

**Состояние: экспериментально.** Первый экземпляр запускал `zrh-lite-znp`
0.5.0 ([ниже](#что-показал-первый-экземпляр)); остальное не проверено. Пины
взяты из пресетов плат XZG и руководства по радио zigbee-rs; первый
экземпляр осмотрен под стоковой прошивкой ([Что показал первый
экземпляр](#что-показал-первый-экземпляр)), что подтверждает чип, flash,
разводку Ethernet, прошивку радио и сброс по USB. Сохраните бэкапы, которые
делаются на этой странице: это путь назад.

HMG-01 Plus (плата «HMG01 PLUS CC2652P7 V1.5») — это конструкция ZigStar
UZG-01: ESP32-WROOM-32 (ESP32-D0WD-V3, 4 MB flash, без PSRAM), Ethernet PHY
LAN8720, мост USB–UART CH340C на USB-C и радиомодуль RF-star RF-BM-2652P4I
(CC2652P7). Образы хаба для него — **lite-редакция**
([lite-edition.md](lite-edition.ru.md)): хаб работает на ESP32 шлюза и
общается с прошивкой координатора на CC2652P7. Выберите образ по этой
прошивке ([какой](lite-edition.ru.md#два-образа-zrhp-или-znp)):

| Образ | На радио | Шаг с радио |
|---|---|---|
| `zrh-lite-<version>` (ZRHP, по умолчанию) | NCP zigbee-rs 0.1.7 или новее | прошить один раз ([шаг 2](#2-радио)) |
| `zrh-lite-znp-<version>` (ZNP) | координатор Z-Stack 3.x.0 от Koenkk, `CC1352P7_coordinator_20240710` или `_20250321` | не нужен, если XZG уже его поставил (проверьте сборку; первый экземпляр пришёл с 20240710) |

Не уверены? `zrh-lite-znp` оставляет радио как есть (и путь назад — только
бэкап ESP32); `zrh-lite` требует прошивки радио, а NCP zigbee-rs для
CC2652P7 на оборудовании ещё не запускался.

## Что показал первый экземпляр
<!-- source: #what-the-first-unit-showed sha256:6ce854ff5666 -->

Экземпляр в заводском состоянии (идентификаторы здесь опущены), прочитанный
esptool и espefuse и осмотренный на плате, под стоковой прошивкой:

| | |
|---|---|
| Прошивка | XZG 20240928 с пресетом платы **UZG-01**: там работают и Ethernet, и Wi-Fi. Пины пресета — те, что копирует `HMG01_PLUS` (LAN8720 по адресу 0, MDC 23, MDIO 18, «питание» PHY у XZG на GPIO5 — это nRST LAN8720, выход тактовой частоты на GPIO17) |
| Радио | координатор Z-Stack 3.x.0 от Koenkk **20240710** (сборка для CC2652P7): `zrh-lite-znp` работает с ним, не трогая радио |
| ESP32 | ESP32-D0WD-V3, ревизия v3.1, без PSRAM |
| Flash | Puya, 4 MB; DIO на 40 MHz (настройка образов lite) работает |
| USB | автосброс esptool через DTR/RTS на CH340C работает: кнопка BOOT не нужна |
| eFuse | без шифрования flash, без secure boot, загрузка по UART разрешена; VDD_SDIO задаётся **strap-пином GPIO12** (без переопределения в eFuse): хаб никогда не управляет GPIO12 (светодиод «mode» XZG на нём не используется) |
| Плата | у LAN8720A **нет своего генератора 50 MHz**: тактовая частота идёт от ESP32 (выход на GPIO17, как в профиле); площадки JTAG ESP32 на обороте (TDI — это GPIO12, strap напряжения flash: подключайте JTAG-зонд только после загрузки ESP32); посадочное место PoE не распаяно (питание от USB) |
| Стоковая таблица разделов | от XZG: `nvs` 20 KiB по 0x9000, `otadata` 8 KiB по 0xE000, `app0` 1 280 KiB по 0x10000, `app1` 1 280 KiB по 0x150000, `spiffs` 1 408 KiB по 0x290000, `coredump` 64 KiB по 0x3F0000. Установка хаба стирает чип и пишет свою ([Раскладка flash](#раскладка-flash)); бэкап flash — путь назад к XZG |

**Первый запуск хаба (`zrh-lite-znp` 0.5.0, временная таблица, 20240710 от
Koenkk на радио).** Установка по USB прошла; хаб загрузился, сессия ZNP
поднялась на GPIO4/GPIO36, сеть на радио была принята, веб-интерфейс
работал через Ethernet. В его логе загрузки было три строки с ошибками,
которых с тех пор нет: запрос подтяжки на GPIO36 (вывод только на вход:
`gpio_pullup_en … GPIO number error`), остановка Ethernet до первого старта
(`esp_eth_stop … driver not started yet`, от подключения netif в
esp-idf-svc) и дважды `not found otadata` (во временной таблице её нет; хаб
больше не вызывает там функции OTA). Без сети настроить Wi-Fi можно было
только через консоль: с тех пор есть точка доступа для настройки и Improv
Serial ([Первая загрузка](#4-первая-загрузка)).

Пока открыто: кнопка (GPIO35) и светодиод (GPIO14), как в профиле, Wi-Fi под
хабом, точка доступа для настройки, updater
([вопросы](#вопросы-для-первого-запуска-хаба)).

## Профиль платы
<!-- source: #board-profile sha256:cc28e569a18b -->

`hub_core::profile::HMG01_PLUS` (консоль `board`):

| Функция | ESP32 | Источник |
|---|---|---|
| Ethernet | LAN8720, адрес MDIO 0, MDC GPIO23, MDIO GPIO18, тактовая 50 MHz — **выход** на GPIO17, nRST PHY на GPIO5 («питание» у XZG): импульс непосредственно перед стартом EMAC и, начиная с поддержки платы GW90-TI, ещё раз драйвером PHY ESP-IDF, когда частота на GPIO17 уже идёт (раньше был только первый импульс: PHY выходил из сброса без тактовой частоты) | XZG `hw.cpp`, конфигурация Ethernet 2 («UZG-01 / HamGeek POE Plus»); первый экземпляр: Ethernet работает с пресетом UZG-01 от XZG, у его LAN8720A нет генератора; GW90-TI (та же конструкция) называет GPIO5 сбросом LAN8720 |
| Данные Ethernet (фиксированы) | TXD0 19, TX_EN 21, TXD1 22, RXD0 25, RXD1 26, CRS_DV 27 | EMAC ESP32 |
| UART радио | ESP32 TX GPIO4 → DIO12 радио, DIO13 радио → ESP32 RX GPIO36, 115 200 Бд, без управления потоком | XZG, конфигурация Zigbee 0; zigbee-rs `rf-bm-2652p4i` |
| Сброс радио | GPIO16, активен низким уровнем | XZG |
| ROM-загрузчик радио (BSL) | GPIO32 → DIO15, активен низким уровнем, удерживается через сброс | XZG; руководство zigbee-rs по CC26x2 |
| Переключатель UART | GPIO33, **низкий** уровень с первых инструкций: радио ↔ ESP32, CH340C ↔ UART0 ESP32 (высокий: CH340C ↔ радио) | XZG, конфигурация «mist» 1; руководство zigbee-rs по CC26x2 (RS2099) |
| Кнопка | GPIO35, нажата = низкий уровень, внешняя подтяжка | XZG, конфигурация «mist» 1 |
| Светодиод | GPIO14 (светодиод «power» у XZG), активен высоким уровнем: шаблоны состояний ([lite-edition.md](lite-edition.ru.md#светодиод-и-кнопка)) | XZG |
| Светодиод, не управляется | GPIO12 (светодиод «mode» у XZG): это strap-пин MTDI ESP32 (напряжение flash при сбросе; у первого экземпляра нет переопределения в eFuse, поэтому управлять им нельзя никогда) | XZG; как на SLZB-06; eFuse первого экземпляра |
| Консоль | UART0 (GPIO1/GPIO3) через CH340C, 115 200 Бд | |

Переопределения разводки радио (`board set tx=… rx=… reset=… baud=…`)
применяются при следующей загрузке; если держать кнопку при старте шлюза,
они игнорируются в этой загрузке.

## Что понадобится
<!-- source: #what-you-need sha256:1c2f7eff7a4f -->

- Компьютер с Python 3 и esptool 5 (`pip install "esptool>=5,<6"`).
  **В esptool 4.x** команды пишутся через подчёркивание: `read_flash`,
  `erase_flash`, `write_flash`, `chip_id`, `flash_id`, `read_mac`
  (параметры те же).
- Кабель USB-C; порт CH340C (`/dev/ttyUSB0` в Linux, `/dev/cu.usbserial-*`
  или `/dev/cu.wchusbserial*` в macOS, `COMx` в Windows).
- Файлы хаба из релиза (пункты HMG-01 Plus в веб-прошивальщике
  устанавливают полный образ, шаг 3; или файлы релиза) или из запуска CI (артефакт `lite-firmware`, те же имена):
  `<image>-<version>-full.bin` — весь образ flash на 4 MB (загрузчик,
  таблица разделов, otadata, updater и хаб; пишется по 0x0), или его части:
  `zrh-lite-<version>-bootloader.bin` (0x1000),
  `zrh-lite-<version>-partitions.bin` (0x8000),
  `zrh-lite-<version>-otadata.bin` (0xE000),
  `zrh-safeboot-<version>-lite.bin` (updater, 0x10000) и
  `<image>-<version>-app.bin` (0xF0000; этот же файл — для обновлений).
  Загрузчик, таблица, otadata и updater общие для обоих образов.
- Только для `zrh-lite`: прошивка радио, NCP zigbee-rs 0.1.7 или новее,
  `zrhp-ncp-cc2652p7-rf-bm-2652p4i-<version>.bin` (релиз GitHub
  `ncp-v<version>` в faronov/zigbee-rs).

В командах ниже `PORT` — порт CH340C. esptool переводит ESP32 в
ROM-загрузчик через линии DTR/RTS CH340C (на первом экземпляре это работает:
кнопка BOOT не нужна).

## 1. Определение и бэкап (ничего не записывается)
<!-- source: #1-identify-and-back-up-nothing-is-written sha256:284b1e6e3452 -->

```sh
esptool --chip esp32 -p PORT chip-id
esptool --chip esp32 -p PORT flash-id        # expect "Detected flash size: 4MB"
esptool --chip esp32 -p PORT read-mac
espefuse -p PORT summary > hmg01-efuse.txt   # VDD_SDIO: XPD_SDIO_FORCE, XPD_SDIO_REG, XPD_SDIO_TIEH
```

Прочитайте всю flash ESP32 **дважды** и сравните:

```sh
esptool --chip esp32 -p PORT -b 460800 read-flash 0 ALL hmg01-esp32-a.bin
esptool --chip esp32 -p PORT -b 460800 read-flash 0 ALL hmg01-esp32-b.bin
shasum -a 256 hmg01-esp32-a.bin hmg01-esp32-b.bin    # must be equal
```

Сохраните `hmg01-esp32-a.bin`: это прошивка шлюза с его настройками (пароль
Wi-Fi, учётные данные MQTT) — личные данные, никому их не передавайте. Файл
содержит всю flash XZG, включая таблицу разделов (таблица первого экземпляра
— в разделе [Что показал первый экземпляр](#что-показал-первый-экземпляр)).

**Сделайте бэкап сети Zigbee** в Zigbee2MQTT или ZHA (бэкап координатора,
`coordinator_backup.json`) и бэкап собственной flash радио: руководство
zigbee-rs по CC26x2, «RF-BM-2652P4I gateways › Flashing», шаги 1–2
(`cc2538-bsl.py … -r radio-backup.bin`, 704 KiB). NCP ZRHP стартует с пустой
сетью; потом хаб может импортировать сеть Z2M/ZHA (**Settings › Migrate from Zigbee2MQTT or ZHA**,
[migration.md](migration.ru.md)).

## 2. Радио
<!-- source: #2-the-radio sha256:8c69a3ef5659 -->

Делайте это, **пока шлюз ещё работает на XZG** (или на прошивке
производителя с режимом USB): его ESP32 переводит радио в загрузчик, а
страница Zigbee в XZG показывает, что сейчас на радио.

**Для `zrh-lite` (ZRHP):** прошейте NCP zigbee-rs. Следуйте руководству
zigbee-rs по CC26x2, «RF-BM-2652P4I gateways › Flashing» (по сети через
«flash Zigbee from URL» в XZG или по USB-C в режиме USB с `cc2538-bsl.py`).
Оставьте скорость последовательного порта Zigbee 115 200.

**Для `zrh-lite-znp` (ZNP):** оставьте координатор Z-Stack 3.x.0 от Koenkk.
Если XZG показывает ревизию старше 20240710 (хаб работает с ней с
предупреждением), обновите её на странице Zigbee в XZG до
`CC1352P7_coordinator_20250321` (или `_20240710`; `Koenkk/Z-Stack-firmware`,
`coordinator/Z-Stack_3.x.0`, сборка CC1352P7 — та, что подходит модулям
CC2652P7). 115 200 Бд, без управления потоком (настройки сборок по
умолчанию).

Каждый образ говорит только на своём протоколе: `zrh-lite` с Z-Stack на радио
(или `zrh-lite-znp` с NCP zigbee-rs) запускается, не находит понятного ему
NCP и сообщает об этом (`hub`, `ncp`); прошейте другой образ или другую
прошивку радио.

**Позже — из самого хаба:** когда хаб работает, **Settings › Zigbee radio
firmware** записывает файл прошивки радио (`.hex` от Koenkk или `.bin` всей
flash) через ROM-загрузчик радио (GPIO32 → DIO_15). Ни XZG, ни режим USB не
нужны. Образ, у которого пин загрузчика не DIO_15 с низким уровнем,
отклоняется; сеть сохраняется и восстанавливается.
[lite-edition.md](lite-edition.ru.md#прошивка-радио-из-хаба).

## 3. ESP32: lite-редакция хаба
<!-- source: #3-the-esp32-the-hubs-lite-edition sha256:22ad93291ca8 -->

**Из браузера:** записи HMG-01 Plus в веб-прошивальщике
(<https://faronov.github.io/zigbee-rs/flasher/>, Chrome или Edge)
устанавливают полный образ по 0x0 со стиранием, после бэкапа из шага 1; порт
CH340C виден в браузере (и в консоли прошивальщика). После установки он
предлагает *Connect to Wi-Fi* (Improv Serial; начиная с первого релиза, где
это есть). Или по USB через esptool:

```sh
esptool --chip esp32 -p PORT erase-flash
esptool --chip esp32 -p PORT -b 460800 write-flash 0x0 zrh-lite-znp-<version>-full.bin   # or zrh-lite-<version>-full.bin
```

(или по частям: `write-flash 0x1000 zrh-lite-<version>-bootloader.bin
0x8000 zrh-lite-<version>-partitions.bin 0xE000
zrh-lite-<version>-otadata.bin 0x10000 zrh-safeboot-<version>-lite.bin
0xF0000 zrh-lite-znp-<version>-app.bin`). Стирание удаляет таблицу XZG, его
настройки и файловую систему; хаб стартует с пустыми `nvs` и `hubdata` и при
первой загрузке создаёт свой API-токен и данные.

### Раскладка flash
<!-- source: #flash-layout sha256:6833942c97ce -->

Таблица safeboot lite-редакции (`firmware/lite/partitions-safeboot.csv`,
[safeboot.md](safeboot.ru.md#классический-esp32-lite-редакция)):

| Раздел | Смещение | Размер | Содержимое |
|---|---|---|---|
| bootloader | 0x1000 | | загрузчик ESP-IDF с откатом приложения |
| таблица разделов | 0x8000 | 4 KiB | |
| `nvs` | 0x9000 | 20 KiB | настройки (`zrh`: Wi-Fi, API-токен), передача управления updater (`sb`) |
| `otadata` | 0xE000 | 8 KiB | какой слот загружается, пробное состояние |
| `safeboot` (factory) | 0x10000 | 896 KiB | updater |
| `app` (ota_0) | 0xF0000 | 2 880 KiB | хаб |
| `hubdata` | 0x3C0000 | 256 KiB | данные хаба (журнал, каталог) |

### Обновления
<!-- source: #updates sha256:6638a7bc9cd8 -->

Когда хаб работает, он обновляется через свой updater и сохраняет настройки,
сеть и устройства ([safeboot.md](safeboot.ru.md)):

- **Веб-интерфейс:** **Settings › Firmware**: **Check for update** (браузер
  читает список релизов) и **Install** (updater скачивает подписанный релиз с
  GitHub; у хаба нет TLS) или **Upload firmware file** с файлом приложения
  (`<image>-<version>-app.bin`). Страница следит за updater, пока хаб не
  вернётся (30–90 с; дольше на медленном канале).
- **Home Assistant:** сущность обновления **Hub firmware** хаба (интеграция
  zigbee-rs-hub), так же.
- **Консоль:** `safeboot` перезапускает в updater, который ждёт по тому же
  адресу (его страница — `http://<address>/`, `/status`) загрузки файла или
  установки.

Новый образ работает в пробном режиме: он подтверждает себя через минуту,
если есть адрес на Ethernet или Wi-Fi (на том, что работает) и отвечает его
приложение; образ, который не сделал этого за 10 минут или сбросился раньше,
возвращает updater, а тот ставит последний рабочий релиз. Updater принимает
оба образа lite (`zrh-lite-` в имени образа): загрузка приложения другого
образа переключает между ними (прошивка радио должна соответствовать; записи
устройств хаба принадлежат бэкенду, который их создал, поэтому сеть
переносится через бэкап, **Settings › Backup and restore**). По USB то же самое —
`write-flash 0xF0000 <image>-<version>-app.bin` (без стирания).

Восстановление без сети: шесть быстрых сбросов подряд (каждый в пределах 10 с
после старта) загружают updater; то же — четыре сбоя подряд; по USB
`esptool --chip esp32 -p PORT erase-region 0xE000 0x2000` (otadata)
заставляет загрузчик запустить updater, а полный образ (со стиранием)
устанавливает всё заново.

### С временной таблицы 0.5.0
<!-- source: #from-050s-interim-table sha256:1f9409ff24da -->

Хаб 0.5.0 устанавливал образы lite с таблицей без updater (приложение в
`factory` по 0xF0000). Чтобы перевести такой экземпляр, не потеряв
настройки и данные, запишите по USB **без стирания** новые загрузчик,
таблицу, otadata и updater **и новое приложение** (`nvs` и `hubdata`
остаются на месте; приложение идёт по тому же адресу 0xF0000). Приложение
нужно: оставшееся в `ota_0` приложение 0.5.0 не имеет `firmware/*` и никогда
не передаст управление updater.

```sh
esptool --chip esp32 -p PORT -b 460800 write-flash 0x1000 zrh-lite-<version>-bootloader.bin \
  0x8000 zrh-lite-<version>-partitions.bin 0xE000 zrh-lite-<version>-otadata.bin \
  0x10000 zrh-safeboot-<version>-lite.bin 0xF0000 zrh-lite-znp-<version>-app.bin
```

## 4. Первая загрузка
<!-- source: #4-first-boot sha256:4c8133ecb974 -->

Откройте консоль на 115 200 Бд (`screen PORT 115200`, `picocom -b 115200
PORT`, PuTTY) и нажмите сброс (или переподключите кабель). Ожидайте строки
вроде:

```text
zrh-gateway 0.2.0 on HamGeek HMG-01 Plus (untested), reset: power-on
app zrh-lite-<version> (ESP-IDF v5.5.6), chip model 1 package … rev v3.1, 2 cores, …   (zrh-lite-znp-<version>)
memory mode no-psram (0 KiB PSRAM; the board has 0 KiB)
flash 4096 KiB, table Ok(Lite), running app @0x0F0000, boot app @0x0F0000
hubdata (256 KiB): …
NCP UART1: tx 4 rx 36 at 115200 Bd, no flow control
hub: application started on the ZRHP backend (zigbee-rs NCP)      (zrh-lite-znp: on the ZNP backend)
ethernet: up 192.168.x.y
```

Затем:

```text
info        firmware, memory, partitions, straps, hub status
board       the pins in use
net         Ethernet and Wi-Fi state
hub         NCP session, Zigbee network, devices, store
ncp bsl     the radio's ROM bootloader: chip ID, flash (704 KiB), IEEE (read only)
mem         internal heap in bytes
token       the API token for the web UI and Home Assistant
safeboot    restart into the updater (updates, above)
```

Без кабеля Ethernet: `wifi set <ssid> <password>`; станция запускается через
10 с без адреса Ethernet. С кабелем станция остаётся выключенной (lite: один
сетевой интерфейс за раз). Если нет ни того, ни другого, через 30 с после
загрузки хаб открывает точку доступа для настройки `zrh-hmg01-plus-XXXX`:
подключитесь к ней с телефона (он предложит войти в сеть и откроет страницу;
иначе откройте `http://192.168.71.1/`), выберите сеть, когда страница
попросит, держите кнопку хаба 3–10 с, пока светодиод не начнёт мигать часто,
затем отпустите (короткое нажатие открывает подключение устройств) — и хаб к
ней подключится (или выберите **Ethernet only**). Затем страница показывает
адрес хаба в вашей сети и `http://zrh-hmg01-plus-xxxx.local/`, а сеть
настройки закрывается через две минуты; консоль тоже печатает адрес. Точка
доступа открытая: пароль Wi-Fi передаётся через неё без шифрования, поэтому
делайте это рядом с хабом и быстро. API-токен там никогда не показывается.

Откройте `http://<address>/` и получите API-токен кнопкой хаба: нажмите
**Get the token with the hub's button** в запросе токена и в течение минуты
подержите кнопку 3–10 с; страница заберёт токен сама (из браузера в подсети
хаба; браузер из другого VLAN получит `forbidden`). Команда консоли `token`
тоже его печатает. Затем создайте сеть (**Create network** на странице Devices) или
импортируйте старую (**Settings › Migrate from Zigbee2MQTT or ZHA**) и добавьте хаб в Home
Assistant (интеграция zigbee-rs-hub, тот же адрес и токен). С `zrh-lite-znp`
сеть, которая уже есть в Z-Stack, поднимается сама; импорт приносит имена и
настройки устройств.

## Возврат к исходной прошивке
<!-- source: #back-to-the-original-firmware sha256:34d8256bf29e -->

```sh
esptool --chip esp32 -p PORT -b 460800 write-flash 0x0 hmg01-esp32-a.bin
```

и, после `zrh-lite`, верните радио на Z-Stack от Koenkk (руководство zigbee-rs
по CC26x2, «Back to Koenkk's Z-Stack»; `zrh-lite-znp` оставлял его как было),
затем восстановите бэкап координатора в Z2M/ZHA.

## Вопросы для первого запуска хаба
<!-- source: #questions-for-the-first-run-of-the-hub sha256:6670b5641b9e -->

Вопросы до первой прошивки закрыты ([Что показал первый
экземпляр](#что-показал-первый-экземпляр)). Для первого запуска хаба
пришлите, пожалуйста, ответы текстом, убрав адреса, MAC- и IEEE-адреса и
имена сетей:

1. Консоль от сброса до первого `ethernet: up` (или `wifi`), затем `info`,
   `board`, `net` и `hub`: какой образ (ожидается `zrh-lite-znp`), получает
   ли Ethernet адрес (LAN8720 на тактовой частоте ESP32 с GPIO17),
   поднимается ли сессия ZNP на Z-Stack 20240710 и сохраняет ли она сеть,
   которая есть на радио.
2. Кнопка и светодиод: открывает ли короткое нажатие кнопки (GPIO35)
   подключение (`hub` показывает `permit join 180 s`)? Что показывает
   светодиод на GPIO14 ([lite-edition.md](lite-edition.ru.md#светодиод-и-кнопка)),
   и тот ли это, который XZG называл «power»?
3. Wi-Fi: с `wifi set <ssid> <password>` и вынутым кабелем запускается ли
   станция через 10 с (`wifi`; ей нужно 68 KiB свободной памяти), и
   возвращается ли Ethernet, когда кабель снова вставлен?
4. Updater: `safeboot` в консоли, затем страница updater по адресу
   `http://<address>/` (Ethernet и, без кабеля, Wi-Fi): отвечает ли она, и
   возвращает ли загрузка того же `-app.bin` через веб-интерфейс
   (**Settings › Firmware › Upload firmware file**) хаб с `firmware/status`
   `trial: confirmed` через минуту?
5. `mem` и `stacks` через час с подключённым Home Assistant и сколько
   устройств Zigbee в сети.
