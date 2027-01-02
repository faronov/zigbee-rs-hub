[English](linux.md) | **Русский**
<!-- source: linux.md sha256:e3b0c44298fc -->

# zigbee-rs-hub в Linux
<!-- source: #zigbee-rs-hub-on-linux sha256:794e9d474b4b -->

`zigbee-rs-hub` — это приложение хаба из ESP-хабов в виде демона для Linux:
тот же движок устройств, веб-интерфейс, WebSocket API (тот, что использует
интеграция Home Assistant), мост MQTT, мост Matter ([ниже](#мост-matter)),
автоматизации, каталог и бэкапы, а
радио подключено к локальному последовательному порту или стоит за мостом
serial-over-TCP в локальной сети. Это один статический бинарник
(`firmware/linux`), образ контейнера и дополнение (add-on) Home Assistant;
доступны начиная с хаба 0.5.0 (первый релиз с ними).

| Пакет | Где |
|---|---|
| Статические бинарники (musl, без зависимостей) | файлы релиза хаба: `zigbee-rs-hub-<version>-linux-<arch>`, проверяются по `SHA256SUMS` |
| Образ контейнера (linux/amd64, linux/arm64, linux/arm/v7) | `ghcr.io/faronov/zigbee-rs-hub:<version>`, `:latest` |
| Дополнение Home Assistant | [faronov/ha-addons](https://github.com/faronov/ha-addons) |
| OpenWrt (с версии хаба 0.7.12) | [Подписанные репозитории и настройка](https://github.com/faronov/openwrt-zigbee-rs-hub/blob/main/README.ru.md): `opkg` до OpenWrt 25.12, `apk` начиная с 25.12. Укажите радио и включите хаб в `/etc/config/zigbee-rs-hub`. |

| Архитектура | Бинарник | Образ | Типичный хост |
|---|---|---|---|
| `x86_64` | да | `linux/amd64` | ПК, NAS, ВМ |
| `aarch64` | да | `linux/arm64` | Raspberry Pi 3/4/5 (64-битная ОС), Home Assistant Green/Yellow |
| `armv6` | с первого релиза после 0.7.12 (hard-float, VFPv2) | нет | оригинальные Raspberry Pi Zero, Zero W и Pi 1 (ARM1176) |
| `armv7` | да | `linux/arm/v7` | Raspberry Pi 2/3 (32-битная ОС) |
| `mips`, `mipsel` | да, по возможности (soft-float, без `--radio sim`; попадают в релиз, если их nightly-сборка прошла) | нет | роутеры с OpenWrt и RAM от 64 MB (ниже) |

## Радио
<!-- source: #radios sha256:65caefce2b1f -->

| Радио | Чип, прошивка | `radio` | `backend` | `baud`, `flow`, `reset` |
|---|---|---|---|---|
| SONOFF ZBDongle-E | EFR32MG21, EmberZNet 6.7+ (EZSP 8+) | `/dev/serial/by-id/usb-ITead_Sonoff_Zigbee_3.0_USB_Dongle_Plus_V2_…` | `ezsp` (или `auto`) | 115200, `xonxoff`, по желанию `dtr-rts` |
| Home Assistant Connect ZBT-1 (SkyConnect) | EFR32MG21, EmberZNet 6.7+ (EZSP 8+) | `/dev/serial/by-id/usb-Nabu_Casa_…` | `ezsp` (или `auto`) | 115200, `rtscts` |
| SMLIGHT SLZB-06M, SLZB-06MG24 (и другие мосты EmberZNet: XZG/ZigStar, ESPHome `stream_server`) | EFR32, EmberZNet 6.7+ (EZSP 8+) | `tcp://192.168.1.30:6638` (IP-адрес моста; имя `.local` — ниже) | `ezsp` (или `auto`) | собственная скорость моста |
| NCP zigbee-rs (платы EFR32MG24, Silicon Labs BRD4187 через VCOM WSTK) | ZRHP | `/dev/ttyACM0` | `zrhp` (или `auto`) | 115200, `none` |
| NCP zigbee-rs на nRF52840 DK (через виртуальный COM-порт его J-Link OB) | nRF52840, ZRHP | `/dev/serial/by-id/usb-SEGGER_J-Link_<serial>-if00` | `zrhp` (или `auto`) | 1000000, `none`; `write_chunk` `auto`: запись по 64 байта (ниже) |
| NCP zigbee-rs на плате nRF52840 с собственным USB (ProMicro, совместимая с nice!nano, Nordic nRF52840 Dongle PCA10059) | nRF52840, ZRHP; проверено на ProMicro с NCP 0.1.11 и хабом 0.7.3 (2026-12-22); PCA10059 — в USB-порту хаба на ESP32-S31 | `/dev/serial/by-id/usb-Zigbee-RS_nRF52840-ProMicro-NCP_<serial>-if00` (ProMicro) | `zrhp` (или `auto`) | 115200 (USB CDC игнорирует скорость), `none`; права на порт: [Последовательные порты](#последовательные-порты) |
| SONOFF ZBDongle-P (и другие стики TI) | TI CC2652P/P7, CC1352P, координатор Z-Stack 3.x.0 (ZNP) | `/dev/serial/by-id/usb-ITead_Sonoff_Zigbee_3.0_USB_Dongle_Plus_…` | `znp` (или `auto`) | 115200, `none`, рекомендуется `dtr-rts`; **экспериментально** ([docs/znp-backend.md](znp-backend.ru.md): проверено на одном ZBDongle-P) |
| SMLIGHT SLZB-06, -06P7, UZG-01, HamGeek HMG-01 Plus (радио TI за TCP-мостом) | TI CC2652P/P7, Z-Stack 3.x.0 | `tcp://…:6638` | `znp` (или `auto`) | собственная скорость моста; **экспериментально** (хостовые тесты и стик CC2652P за локальным мостом; на этих платах ещё не запускалось) |
| ZiGate v1, PiZiGate, ZiGate Ethernet (`ser2net`) | NXP JN5169, **образ Hub NCP ABI** из zigate-jn5169-firmware (не стоковые 3.1e/3.21) | `/dev/ttyUSB0`, `/dev/ttyAMA0` или `tcp://…` | только `zigate` (никогда `auto`) | 115200, `none`, `reset` `none`; **экспериментально**, работал на одном модуле JN5169 ([docs/zigate-backend.md](zigate-backend.ru.md): прошивка, ограничения, чек-лист HIL) |

`auto` опрашивает радио при каждом старте: проба EmberZNet (сброс ASH и
версия), проба zigbee-rs (рукопожатие связи ZRHP), затем проба Z-Stack (MT
`SYS_PING`, `SYS_VERSION`, `SYS_GET_EXTADDR` на заданной скорости: 115200 для
Z-Stack); ни одна ничего не записывает в радио и не трогает DTR и RTS (с
`reset = "dtr-rts"` радио один раз сбрасывается перед ними; Z-Stack тогда
даётся 4 с на загрузку). Ответивший бэкенд сохраняется в `ncp.json` и в
следующий раз опрашивается первым. EmberZNet старше 6.7 (EZSP до 8, старый
формат кадров) отвергается: обновите радио прошивальщиком производителя.
EZSP 19 (EmberZNet 9.1.0), EZSP 13 (7.4.x) и EZSP 9 (EmberZNet 7.1.1 на ZBT-1, на macOS и в
USB-порту ESP32-S31: удерживаемая сеть, бэкап и восстановление, poll
спящих устройств) проверены на оборудовании; остальные версии работают по
исходникам SDK и на симуляторе, и сессия на любой другой версии
пишет в лог, что версия ещё не проверена на
оборудовании (docs/ezsp-backend.md, «Versions»). Радио Z-Stack сообщается со
своим `SYS_VERSION` (продукт, сборка, версия MT и транспорт: `hub/info`
`ncp_fw`, `hub/system` `radio.detection.identity`); бэкенд ZNP работает
только с Z-Stack 3.x.0 (Z-Stack 1.2 и 3.0.x стиков CC2530/CC2531
обнаруживаются и отвергаются). Для стика Z-Stack рекомендуется
`reset = "dtr-rts"`: его RTS даёт импульс на RESET при отпущенном DTR (пине
ROM-загрузчика), как делают zigpy-znp и Zigbee2MQTT.

`--probe` опрашивает радио так же, печатает ответившее в JSON и завершается
(код 0 или 1, если никто не ответил); в радио и каталог данных ничего не
записывается, хаб не запускается (сначала остановите работающий демон: у
радио один клиент):

```sh
$ zigbee-rs-hub --radio tcp://192.168.1.31:6638 --probe
{
  "backend": "znp",
  "firmware": "Z-Stack 3.x.0 20250321 (MT 2.7.1, transport 2)",
  "found": "TI Z-Stack NCP, Z-Stack 3.x.0 20250321 (MT 2.7.1, transport 2), IEEE 00124b00xxxxxxxx",
  "ieee": "00124b00xxxxxxxx",
  "probes": [{"error": "no EZSP answer: …", "probe": "ezsp"}, {"error": "no ZRHP session", "probe": "zrhp"}, {"error": null, "probe": "znp"}],
  "radio": "tcp://192.168.1.31:6638",
  "version": {"maint": 1, "major": 2, "minor": 7, "product": 1, "product_name": "Z-Stack 3.x.0", "revision": 20250321, "transport": 2}
}
```

`hubctl (--serial PATH | --tcp HOST[:PORT]) probe` делает то же самое с
компьютера.

**nRF52840 DK (SEGGER J-Link VCOM).** Встроенный J-Link OB платы DK передаёт
UART NCP zigbee-rs (1 000 000 Бд, без управления потоком, `backend =
"zrhp"`) как виртуальный USB COM-порт. Пока включён интерфейс накопителя
J-Link (его диск `JLINK`), он портит или теряет USB-передачи от хоста к
устройству длиннее одного 64-байтового пакета, поэтому кадр к радио длиннее
64 байт (данные APS с большой нагрузкой, восстановление бэкапа, install code)
может потеряться. `write_chunk = "auto"`, значение по умолчанию, находит
J-Link VCOM по имени `/dev/serial/by-id/usb-SEGGER_J-Link_…` или по USB vendor
ID 0x1366 в sysfs (в том числе в контейнере без `/dev/serial`) и пишет кадры
по 64 байта, каждый отдельной записью (Linux отправляет каждую запись
отдельной USB-передачей); стартовый лог об этом сообщает (`radio: … write
chunk 64 B (SEGGER J-Link VCOM, auto)`), а `--check-config` показывает, что
выбрал `auto`. Либо один раз отключите интерфейс накопителя через J-Link
Commander и задайте `write_chunk = 0` для записи кадров целиком:
`JLinkExe -device NRF52840_XXAA -if SWD -speed 4000 -autoconnect 1 -SelectEmuBySN <serial>`,
затем `MSDDisable`, затем отключите и включите питание платы (`MSDEnable`
включает интерфейс обратно).

Удалённое радио (`tcp://…`) — это удалённое радио ESP-хабов
([docs/remote-radio.md](remote-radio.ru.md), крейт `hub-link`): те же
переподключения (сразу после соединения, продержавшегося 30 с с
корректными кадрами, иначе через 0,5, 1, 2 … 10 с), TCP keepalive (5 с, 3
пробы с интервалом 2 с), то же состояние (`hub/info` `radio`, `network/info`
`radio`, `network/diagnostics`, `hub/system` `radio`) и предупреждения:
ошибки протокола в потоке или мост, который сразу закрывает пять соединений
подряд (его единственный слот занят другим клиентом). Мост serial-over-TCP
принимает одного клиента: сначала остановите на нём Zigbee2MQTT или ZHA.
Аппаратного сброса по TCP нет (бэкенды сбрасывают радио программно: Z-Stack —
через `SYS_RESET_REQ`), а мосты по Wi-Fi надёжны меньше, чем по Ethernet. У
Z-Stack нет своего канального уровня: после каждого нового подключения хаб
проверяет, что радио сохранило сессию (Z-Stack, перезапустившийся, пока моста
не было, получает новую). EmberZNet после каждого нового подключения
начинает новую сессию (сброс ASH): другое радио за мостом проверяется, как
при запуске, и ничего, проверенного до этого, на нём не выполняется. Радио
задаётся этой конфигурацией: в
веб-интерфейсе здесь нет карточки Zigbee radio, а `hub/radio/set`
отклоняется (`hub/radio` сообщает, что работает).

**Ваша сеть и записи хаба:** как и на ESP-хабах, радио, которое ведёт другую
сеть (созданную Zigbee2MQTT на этом мосту, другой стик), не получает записи
хаба: ZRHP сообщает `ownership: mismatch`, EZSP и ZNP держат записи закрытыми
(`registry` `foreign` или `unverified`), автоматизации и изменения устройств
отклоняются (`registry_read_only`), трафик к устройствам не уходит, пока вы
не восстановите на нём сеть хаба (`network/restore`), не заберёте его сеть
(`network/import`) или, на EmberZNet и Z-Stack, не примете или не очистите
записи (remote-radio.md, «Your network and the hub's records»). EmberZNet идёт
дальше: сеть, которой не владеют записи хаба, даже не запускается (в том
числе на новом хабе). Она остаётся вне эфира, `network/info` `held`
показывает её канал и число дочерних устройств, а `network/adopt` (`confirm`
`"ADOPT"`, **Settings › Network ›** *Adopt network*) запускает её как сеть
хаба, `network/reset` заменяет её (docs/ezsp-backend.md, «Stored networks»).

Называйте мост по IP-адресу (зарезервируйте его в DHCP). Имя `….local`
(`tcp://slzb-06m.local:6638`) работает там, где на него кто-то отвечает: у
статического бинарника нет NSS (нет nss-mdns, нет Avahi), поэтому демон
спрашивает системный резолвер (`/etc/resolv.conf`), а затем само имя
запросом multicast DNS на каждом интерфейсе. В сети хоста это находит мост; в
дополнении Home Assistant имена `.local` разрешает DNS Supervisor (через
systemd-resolved хоста в Home Assistant OS); в контейнере в сети bridge (по
умолчанию в Docker) ни то ни другое до локальной сети не доходит:
используйте адрес или `--network host`.

## Установка бинарника (systemd)
<!-- source: #install-the-binary-systemd sha256:c0647351eec2 -->

Выберите релиз с бинарником для вашего процессора. Для оригинальных Pi Zero,
Zero W и Pi 1 нужен `armv6`, а не `armv7`. В CI сборку ARMv6 запускаем
на эмуляторе ARM1176; на самой плате Raspberry Pi её не проверяли.

```sh
v=0.7.11 arch=aarch64   # пример; укажите версию и архитектуру из релиза
base=https://github.com/faronov/zigbee-rs-hub/releases/download/hub-v$v
curl -LO $base/zigbee-rs-hub-$v-linux-$arch -LO $base/SHA256SUMS
sha256sum --ignore-missing -c SHA256SUMS
sudo install -m 755 zigbee-rs-hub-$v-linux-$arch /usr/local/bin/zigbee-rs-hub
```

Из `firmware/linux/dist/` в исходниках: unit, конфигурация для правки и
правила udev:

```sh
sudo install -m 644 zigbee-rs-hub.service /etc/systemd/system/
sudo install -d /etc/zigbee-rs-hub
sudo install -m 644 config.example.toml /etc/zigbee-rs-hub/config.toml
sudoedit /etc/zigbee-rs-hub/config.toml        # radio, backend, flow
sudo systemctl daemon-reload
sudo systemctl enable --now zigbee-rs-hub
journalctl -u zigbee-rs-hub -f                  # the API token is printed at the first start
```

Unit запускает демон от динамического пользователя в группе `dialout`
(группа последовательных портов в Debian, Ubuntu и Raspberry Pi OS; в Arch —
`uucp`: поменяйте `SupplementaryGroups`), с данными в
`/var/lib/zigbee-rs-hub` и остальной системой только для чтения. При ручном
запуске пользователю тоже нужна эта группа: `sudo usermod -aG dialout $USER`,
затем войдите в систему заново.

### Последовательные порты
<!-- source: #serial-ports sha256:5be8374d02b7 -->

Называйте радио через `/dev/serial/by-id/…`, а не `/dev/ttyUSB0`: номер
зависит от порядка, в котором найдены адаптеры. `ls -l /dev/serial/by-id/`
их перечисляет. `firmware/linux/dist/99-zigbee-rs-hub.rules` (в
`/etc/udev/rules.d/`) даёт распространённым адаптерам группу `dialout` и
короткое имя `/dev/zigbee`; `udevadm info -q property /dev/ttyUSB0`
показывает vendor и product ID адаптера. Для NCP zigbee-rs на собственном USB
(`/dev/ttyACM*`) в этих правилах записи нет: порт остаётся в группе, заданной
дистрибутивом (обычно `dialout`), или в той, что задаёт ваше правило udev, и
пользователь хаба должен состоять в этой группе (её показывает
`stat -Lc '%G %a' /dev/serial/by-id/…`).

ModemManager опрашивает новые последовательные порты и может занять
Zigbee-адаптер на несколько секунд; отключите его (`systemctl disable --now
ModemManager`) или исключите адаптер (`ENV{ID_MM_DEVICE_IGNORE}="1"` в
правиле udev).

### OpenWrt (mips, mipsel)
<!-- source: #openwrt-mips-mipsel sha256:392078336adc -->

Цели MIPS в Rust — tier 3 (нет готовой стандартной библиотеки): релиз
собирает их по возможности (неудачная сборка лишь выкидывает их из этого
релиза), закреплённым nightly с `-Zbuild-std`, soft-float, статически с musl
(не position-independent), как и userland OpenWrt (MIPS32r2: `ath79`,
`ramips`; CI запускает их под QEMU, на роутере ещё нет). С несколькими
устройствами демон занимает около 12 MB RAM, так что нужен роутер с 64 MB и
больше; бинарник — около 7 MB (из них 2 MB — мост Matter), каталог данных — 1,2 MB плюс хранилище OTA
(`ota_store_mb = 0` его отключает). Мост Matter работает на `br-lan`
(`matter_interface` — для другого LAN-моста), никогда не на WAN. В сборках MIPS нет `--radio sim` и
HTTPS-клиента: сами они ничего не скачивают, в том числе каталог
([#364](https://github.com/faronov/zigbee-rs-hub/issues/364); его загружают
веб-интерфейс или Home Assistant). Держите каталог данных на постоянном
хранилище (`/etc/zigbee-rs-hub` или USB-флешка, не `/tmp`) и используйте
USB-адаптер последовательного порта, для которого у ядра есть драйвер
(`kmod-usb-serial-cp210x`, `kmod-usb-serial-ch341`, `kmod-usb-acm`), или
TCP-радио. Роутер с несколькими мегабайтами flash: см.
[OpenWrt с маленькой flash](#openwrt-с-маленькой-flash). Скрипт init для
procd (`/etc/init.d/zigbee-rs-hub`, затем
`/etc/init.d/zigbee-rs-hub enable && /etc/init.d/zigbee-rs-hub start`):

```sh
#!/bin/sh /etc/rc.common
START=99
USE_PROCD=1
start_service() {
    procd_open_instance
    procd_set_param command /usr/bin/zigbee-rs-hub --config /etc/zigbee-rs-hub/config.toml --data-dir /etc/zigbee-rs-hub/data
    # Started again when it exits (a lost radio, a failed restart).
    procd_set_param respawn 3600 5 0
    # Time to save the data at a stop (procd's default is 5 s).
    procd_set_param term_timeout 75
    procd_set_param stderr 1
    procd_close_instance
}
```

## Docker
<!-- source: #docker sha256:f19fe165b3d3 -->

```sh
radio=/dev/serial/by-id/usb-ITead_Sonoff_Zigbee_3.0_USB_Dongle_Plus_V2_…
docker run -d --name zigbee-rs-hub --restart unless-stopped \
  --user 1000:1000 --group-add "$(stat -Lc %g "$radio")" \
  -p 8080:8080 -v zigbee-rs-hub:/data \
  --device "$radio":/dev/zigbee \
  ghcr.io/faronov/zigbee-rs-hub --radio /dev/zigbee --backend ezsp --flow xonxoff
docker logs zigbee-rs-hub 2>&1 | grep "API token"
```

TCP-радио устройство не нужно: `--radio tcp://192.168.1.30:6638`. Параметры
можно передавать и переменными окружения (`-e ZRH_RADIO=…`). Данные лежат в
томе (`/data`). Мосту Matter вместо `-p` нужна сеть хоста (`--network host`:
его многоадресный mDNS не проходит через мостовую сеть Docker;
[мост Matter](#мост-matter)); без неё выключите его (`-e ZRH_MATTER=false`).

**Пользователь и права на устройство.** Без `--user` контейнер работает от
root (как и дополнение Home Assistant); `--user 1000:1000` запускает хаб от
непривилегированного пользователя. Узел устройства, который создаёт
`--device`, сохраняет владельца, группу и права хоста (`root:dialout 0660` в
большинстве дистрибутивов), поэтому пользователю нужна группа узла:
`--group-add` с её номером (`stat -Lc %g` выше; `--group-add dialout` называет
группу образа, 20, которая совпадает только в Debian, Ubuntu и Raspberry Pi
OS). Новый именованный том получает `/data` образа (владелец 1000, права
0700); bind mount (`-v /srv/zigbee-rs-hub:/data`) сначала требует `chown
1000:1000`. Выберите пользователя до первого запуска: файлы, записанные
контейнером от root, принадлежат root.

**Остановка:** при остановке хаб сохраняет свои данные; на медленном диске или
SD-карте это занимает время, и хаб ждёт до 60 с. Docker убивает контейнер
через 10 с: дайте ему больше параметром `--stop-timeout 75` у `docker run`
(`stop_grace_period: 75s` в Compose).

**Адаптер отключён:** хаб снова открывает устройство, когда оно вернётся;
узел устройства в контейнере после повторного подключения может устареть
(другой номер устройства), поэтому хаб завершается через
`exit_on_radio_loss` (60 с), и Docker запускает его снова
(`--restart unless-stopped`), заново находя устройство.

## Home Assistant
<!-- source: #home-assistant sha256:e2b2c249b36b -->

- **Дополнение** ([faronov/ha-addons](https://github.com/faronov/ha-addons);
  amd64 и aarch64, как Home Assistant с 2025.12): **Settings › Add-ons ›
  Add-on store › ⋮ › Repositories**, добавьте
  `https://github.com/faronov/ha-addons`, установите *zigbee-rs hub*,
  выберите радио в его конфигурации. Веб-интерфейс открывается в боковой
  панели Home Assistant (ingress: токен там не нужен), а дополнение
  объявляет хаб Home Assistant через Supervisor (discovery: служба
  `zigbee_rs_hub` с адресом, портом и токеном), когда радио поднято и
  известен IEEE-адрес координатора (уникальный ID интеграции; не позже
  чем через 90 с после старта): интеграция
  (0.10.0 или новее) добавляет его после одного подтверждения.
- **Интеграция** ([ha-zigbee-rs-hub](https://github.com/faronov/ha-zigbee-rs-hub)):
  хост, порт 8080 и токен, как для ESP-хабов.
- **Matter:** дополнение работает в сети хоста, поэтому его мост Matter
  можно добавить в интеграцию Matter Home Assistant (Settings › Matter в
  веб-интерфейсе хаба: код сопряжения), как в Apple Home или Google Home.
  Сначала у Matter Server в Home Assistant нужно включить test-net DCL
  (тестовая аттестация моста, [мост Matter](#мост-matter)). Параметр
  дополнения `matter: false` выключает мост. В сети хоста веб-интерфейс и
  API для клиентов в сети — на порту из параметра `port` дополнения (8080);
  прокси ingress Supervisor подключается к порту, который назначает
  Supervisor (`/addons/self/info` `ingress_port`), и демон слушает и его.

## Мост Matter
<!-- source: #matter-bridge sha256:1bac6e9b7639 -->

Устройства Zigbee хаба как мостовые устройства узла Matter
([matter-bridge.md](matter-bridge.ru.md): типы устройств, ввод в сеть,
ограничения), как в образе ESP32-S3 `zrh-pr2-matter`. Включён по умолчанию
во всех сборках (и в MIPS); `matter = false` убирает его (тогда `matter/*`
отвечает `unsupported`), Settings › Matter › Turn off (или
`matter/config/set`) выключает и включает его (демон перезапускается).
Работает с любым бэкендом (ZRHP, EZSP, ZNP): мост — клиент собственного API
хаба. **Экспериментальный, тестовая аттестация** (вендор 0xFFF1):
контроллеры предупреждают, а Matter Server в Home Assistant требует опцию
`enable_test_net_dcl` (Settings › Apps › Matter Server › Configuration).

- **Ввод в сеть:** по сети с кодом настройки (без Bluetooth): Settings ›
  Matter показывает код сопряжения и QR-код (`matter/pairing`; при старте
  они есть и в журнале). Мост, ещё не добавленный ни в один контроллер,
  открыт для сопряжения; «Open pairing» снова открывает его на 15 минут для
  другого контроллера. «Reset Matter…» (`matter/reset`) удаляет все
  контроллеры и карту конечных точек; Zigbee остаётся как есть.
- **Сеть:** UDP `matter_port` (5540) по IPv6 и IPv4 одного интерфейса:
  `matter_interface`, иначе LAN-интерфейса хоста: сначала интерфейс
  маршрута по умолчанию (в OpenWrt — `br-lan`, ведь маршрут по умолчанию
  там идёт через WAN), иначе лучший из остальных (поднят, есть IPv4 и IPv6
  link-local). Никогда не loopback, не мосты Docker (`docker0`, `br-` и 12
  hex-цифр), не veth, не VPN-туннели и не WAN с обычным именем (`wan`,
  `wan6`, `pppoe-*`, `wwan*`, `wwp*`, `rmnet*`, `lte*`), если только его не
  назвал `matter_interface`. На роутере, где LAN — не `br-lan`, задайте в
  `matter_interface` интерфейс LAN. Многоадресные пакеты (mDNS) уходят
  только через этот интерфейс. Matter нужен IPv6 в локальной сети
  (link-local достаточно). Брандмауэр должен пропускать UDP `matter_port`
  и 5353.
- **mDNS:** собственный ответчик rs-matter отвечает за службы Matter моста
  (`_matterc._udp`, `_matter._tcp`) на UDP 5353 рядом с Avahi хоста,
  systemd-resolved или zeroconf Home Assistant (порт общий благодаря
  `SO_REUSEADDR`, каждое многоадресное сообщение получают все ответчики);
  его имя хоста составлено из MAC-адреса интерфейса, а не из имени хоста.
- **Другой узел Matter на хосте** (второй мост, контроллер Matter, который
  слушает 5540): `matter_port = 5541`; порт объявляется через mDNS.
- **Состояние:** `matter/` в каталоге данных (ниже): сохраняйте его вместе с
  остальным, иначе контроллеры потеряют мост.

### Обнаружение Home Assistant (Avahi)
<!-- source: #home-assistant-discovery-avahi sha256:9cc9687845e9 -->

Демон сам не объявляет свой API через mDNS (на UDP 5353 отвечает только
его мост Matter — за свои службы Matter). На хосте с Avahi файл службы объявляет API отдельного хаба так же,
как это делают ESP-хабы (`_zigbee-rs-hub._tcp`,
[device-support 15](device-support.ru.md#15-граница-с-интеграцией-home-assistant)),
и Home Assistant предлагает его добавить; Avahi перечитывает файл, когда он
меняется. `/etc/avahi/services/zigbee-rs-hub.service`:

```xml
<?xml version="1.0" standalone="no"?>
<!DOCTYPE service-group SYSTEM "avahi-service.dtd">
<service-group>
  <name replace-wildcards="yes">zrh-%h</name>
  <service>
    <type>_zigbee-rs-hub._tcp</type>
    <port>8080</port>
    <txt-record>id=COORDINATOR_IEEE</txt-record>
    <txt-record>path=/api</txt-record>
  </service>
</service-group>
```

`port` — порт `listen` демона; `COORDINATOR_IEEE` — IEEE-адрес его
координатора (`hub/info` `coordinator_ieee` или журнал демона при старте:
`coordinator …`), чтобы обнаруженный хаб и запись, добавленная по адресу,
были одной записью. Без строки `id` Home Assistant всё равно предлагает хаб
и берёт ID у него, когда введён токен (у демона нет кнопки привязки). Не для
дополнения: его объявляет обнаружение через Supervisor.

## Конфигурация
<!-- source: #configuration sha256:c9d64c360589 -->

Каждый ключ можно задать в файле конфигурации (TOML; `.json` — JSON-объект,
как `/data/options.json` у дополнения), переменной окружения `ZRH_<KEY>` и
параметром `--<key>` (`_` → `-`). Командная строка важнее окружения,
окружение — файла; пустое значение оставляет ключ как был. Файл задаётся
`--config FILE` (или `ZRH_CONFIG`), иначе берётся
`/etc/zigbee-rs-hub/config.toml`, если он есть. `--check-config` печатает
итог, `--help` — все параметры.

| Ключ | По умолчанию | |
|---|---|---|
| `radio` | (обязателен) | последовательное устройство, `tcp://HOST[:PORT]` (порт по умолчанию 6638; IPv6 в квадратных скобках) или `sim` |
| `serial_port` | | последовательное устройство, используется, когда `radio` пуст (список устройств дополнения) |
| `backend` | `auto` | `auto` (EmberZNet, zigbee-rs, затем Z-Stack), `zrhp`, `ezsp`, `znp` (Z-Stack 3.x.0 на последовательном порту или по TCP; экспериментально), `zigate` (ZiGate с образом Hub NCP ABI; экспериментально, `auto` его не выбирает, [docs/zigate-backend.md](zigate-backend.ru.md)) |
| `baud` | 115200 | скорость порта; для TCP-радио — скорость UART моста, если известна (по ней ZRHP распределяет кадры своей связи) |
| `flow` | `none` | `none`, `rtscts`, `xonxoff` (только EZSP) |
| `write_chunk` | `auto` | сколько байт кадра пишется в последовательное радио за раз, каждый кусок отдельной записью: от `0` (кадры целиком) до 4096; `auto` пишет по 64 в SEGGER J-Link VCOM (у nRF52840 DK, см. «Радио») и кадры целиком в любой другой порт. Заданное значение, включая `0`, перекрывает `auto`; на TCP-радио не влияет |
| `reset` | `none` | `dtr-rts`: сбрасывать радио через DTR/RTS (цепь автосброса SONOFF ZBDongle-E/-P и плат ESP; не с `rtscts`, не по TCP): радио EmberZNet — при каждом старте перед пробами автоопределения, NCP zigbee-rs — если не отвечает; стик Z-Stack — когда его сбрасывает хост (RTS на RESET, DTR отпущен) |
| `serial_reopen` | `true` | снова открывать последовательное радио после сбоя (отключение) с его скоростью и управлением потоком; `false`: сразу завершаться (см. «Поведение») |
| `exit_on_radio_loss` | 60 | сколько секунд последовательное радио может отсутствовать, прежде чем демон завершится с кодом 1, чтобы systemd, Docker или Supervisor запустили его снова; `0` (или `false`) — никогда |
| `data_dir` | `/var/lib/zigbee-rs-hub` | каталог данных (`/data` в образе) |
| `listen` | `0.0.0.0` | адрес HTTP, `HOST` или `HOST:PORT` |
| `port` | 8080 | HTTP-порт: веб-интерфейс на `/`, WebSocket API на `/api` |
| `token` | генерируется | API-токен; если задан, веб-интерфейс не может его сменить |
| `name` | `zigbee-rs-hub <version> (Linux)` | имя хаба (`auth_ok`, `hub/info`) |
| `log_level` | `info` | от `error` до `trace` (`-v`, `-vv`) |
| `ota_store_mb` | 4 | хранилище OTA-образов устройств Zigbee, MiB (0: только потоковые образы) |
| `wifi_channel` | | канал Wi-Fi поблизости (1–14), который обходят советы по каналу после сканирования энергии |
| `trusted_proxy` | | ingress-прокси Home Assistant (`172.30.32.2`): его WebSocket-соединениям с `X-Ingress-Path` токен не нужен |
| `ha_discovery` | `true` | объявлять хаб Home Assistant через Supervisor (только когда демон запускает он) |
| `catalog_key` | | дополнительный доверенный ключ подписи каталога (Ed25519, 64 hex-цифры; для тестов) |
| `matter` | `true` | мост Matter ([мост Matter](#мост-matter)); `false` — без него (`matter/*` отвечает `unsupported`) |
| `matter_port` | 5540 | UDP-порт моста Matter |
| `matter_interface` | | интерфейс, на котором работает мост Matter (`eth0`, `br-lan`); по умолчанию LAN-интерфейс хоста (маршрута по умолчанию; в OpenWrt — `br-lan`; никогда не WAN) |
| `updates_preset` | `default` | `small-flash`: все автоматические загрузки выключены (`catalog_updates false`, `ota_images stream`, `ncp_updates manual`); ключи ниже его перекрывают (см. [Обновления и загрузки](#обновления-и-загрузки)) |
| `catalog_updates` | `true` | автоматические обновления каталога; `false` — только вручную (Catalog › Update) |
| `ota_images` | `store` | OTA-образы устройств Zigbee: `store` (хранятся в `ota.bin`), `stream` (не хранятся: образ отдаёт Home Assistant, пока устройство его скачивает), `off` (без OTA устройств) |
| `ncp_updates` | `online` | прошивка радио (NCP zigbee-rs): `online` (загрузки и собственное скачивание хаба), `manual` (только загрузки), `off` |
| `self_update` | `false` | хаб заменяет собственный бинарник (см. [Самообновление](#самообновление)); никогда в контейнере и для бинарника из пакета |
| `self_update_unsigned` | `false` | принимать и загруженный бинарник без подписанного заявления релиза |
| `self_update_stage_dir` | `/tmp` | где новый бинарник ждёт перезапуска, если на файловой системе бинарника нет места на два |
| `space_reserve_kib` | 1024 | свободное место, оставляемое на файловой системе каталога данных и бинарника, KiB … |
| `space_reserve_percent` | 5 | … или такая доля от неё, что больше (не более 64 MiB) (см. [Свободное место](#свободное-место)) |

`--probe` (только командная строка) опрашивает радио и печатает ответившее
(см. «Радио»); с `--backend zigate` опрашивается только ZiGate (`HUB_INFO` и
его версия), и код выхода 0 бывает только для образа Hub NCP ABI
(отклонённый `HUB_INFO` — стоковая прошивка; оставшийся без ответа
сообщается как неизвестно что, а не как стоковая), а с `--probe-rf-module M`
— только если образ сообщает вариант RF-модуля `M`; `--check-config`
печатает конфигурацию; оба завершаются.

`--radio sim` запускает симулированное радио (ZRHP, или `--backend ezsp`,
`--backend znp` или `--backend zigate`), чтобы попробовать хаб без оборудования; `--sim-devices`
добавляет две розетки и датчик, `--sim-z2m-devices` — датчик, лампу, розетку
и пульт (ZRHP), `--sim-demo` — десять устройств демонстрационного дома (ZRHP).

## Каталог данных
<!-- source: #data-directory sha256:b8cdc3fb64b6 -->

| Файл | Что | На ESP-хабах |
|---|---|---|
| `journal.bin` | хранилище хоста: сеть и её ключи, реестр устройств, настройки (128 KiB) | журнал `hubdata` |
| `catalog.bin` | каталог определений и веб-инструменты (1 MiB): по умолчанию полный каталог, который хаб сам скачивает по HTTPS (закреплённые корневые сертификаты; не в сборках MIPS, где каталог загружают веб-интерфейс или Home Assistant); **Catalog › Mode** `on demand` хранит только определения ваших устройств | область каталога в `hubdata` |
| `ota.bin` | OTA-образы устройств Zigbee (`ota_store_mb`) | неактивный слот приложения |
| `mqtt.json` | настройки моста MQTT | NVS |
| `token` | API-токен (0600) | NVS |
| `ncp.json` | бэкенд, ответивший последним | NVS |
| `crash.json` | последняя паника, пока следующий запуск не сохранит её в журнал (`hub/crash`) | запись о панике в RTC |
| `matter/` | мост Matter: `code` (код настройки), `epmap` (ID конечных точек), `enabled`, `serial`; `kv/` — фабрики, ACL и сессии стека (по файлу на ключ, заменяется атомарно) | NVS `matter`, `matter_stack` |
| `updates.json` | настройки обновлений из веб-интерфейса (`updates/set`) для следующего запуска | |

Журнал и хранилище OTA — это образы flash в файлах (каждая запись
синхронизируется), поэтому журнал сохраняет защиту от отключения питания;
небольшие файлы заменяются атомарно. Файлы создаются с правами 0600 в
каталоге 0700: журнал содержит сетевой ключ. Блокировка не пускает в каталог
второй демон. Делайте бэкап сети из веб-интерфейса или Home Assistant
(`network/backup`), а не копированием файлов работающего хаба.

## Обновления и загрузки
<!-- source: #updates-and-downloads sha256:7bc08aff559e -->

Что хаб скачивает и записывает сам: каждый переключатель задаётся в
конфигурации (тогда он зафиксирован, веб-интерфейс показывает его
неактивным), иначе в Settings › Updates and downloads (`updates/set`,
хранится в `updates.json`, действует со следующего запуска), иначе берётся
значение по умолчанию:

| Переключатель | По умолчанию | Выключен |
|---|---|---|
| `catalog_updates` | каталог проверяется ежедневно и более новый устанавливается (самим хабом, а в сборках MIPS — веб-интерфейсом или Home Assistant); определения новых устройств подкачиваются | ничего автоматически: `catalog/config` не даёт включить `auto_update` и `auto_fetch`; Catalog › Update по-прежнему работает |
| `ota_images` | `store`: образ, загруженный Home Assistant или веб-интерфейсом, остаётся в `ota.bin` (`ota_store_mb`) для всех устройств, которым он нужен | `stream`: без `ota.bin` (оставшийся с прошлого раза удаляется при запуске): образ отдаёт Home Assistant, пока устройство его скачивает, в каталог данных ничего не пишется; `off`: OTA устройств через хаб нет |
| `ncp_updates` | `online`: NCP zigbee-rs обновляется загрузкой или собственным скачиванием хабом подписанного релиза (`ncp/update/online`) | `manual`: только загрузки (хранятся в RAM); `off`: `ncp/update/*` отклоняются |
| `self_update` | выключено | включено: см. [Самообновление](#самообновление) |

`updates_preset = "small-flash"` ставит первые три в `false`, `stream` и
`manual`: хаб ничего не скачивает и не хранит образов; каталог остаётся
установленным, пока его не обновят вручную. Тот же пресет есть в Settings ›
Updates and downloads. В `hub/system` — действующие настройки (`updates`) и
файловая система каталога данных (`disk`: `total_kib`, `available_kib`,
`reserve_kib`, `used_by_hub_kib`); `hub/info` `maintenance` содержит
`updates`.

### Свободное место
<!-- source: #free-space sha256:3a08a86b37db -->

Прежде чем записать скачанное или загруженное (банк каталога, его
веб-инструменты, манифест или шарды, OTA-образ устройства Zigbee,
собственный бинарник), хаб проверяет файловую систему назначения
(`statvfs`): нужен размер файла (из подписанного манифеста, объявленного
размера загрузки или заявления релиза) плюс резерв — `space_reserve_kib`
(1 MiB) или `space_reserve_percent` (5 %) файловой системы, что больше, но
не более 64 MiB. Иначе запрос отклоняется с `insufficient_space` до того,
как что-либо записано, а сообщение говорит, сколько нужно и сколько есть
(также в журнале, а для собственного скачивания каталога — в
`catalog/status` `sync.last_error`). Файл хранилища OTA создаётся или
растёт, только если для него есть место; иначе хаб отдаёт образы потоком.

`catalog.bin` и `ota.bin` — области фиксированного размера, которые
перезаписываются на месте: на ext4 это не занимает нового места, но на
сжимающей файловой системе (оверлеи JFFS2 и UBIFS в OpenWrt) стёртые байты
почти ничего не занимают, а записанные — свой размер, поэтому учитывается
каждый записываемый байт. Ничего не накапливается: новый банк каталога
заменяет прежний в своей области, а слот прежнего банка стирается, когда
новый стал активным; меньший `ota_store_mb` (или `ota_images`
`stream`/`off`) уменьшает или удаляет `ota.bin` при следующем запуске;
скачивание идёт во временный файл, который удаляется при неудаче; небольшие
файлы заменяются атомарно.

### Самообновление
<!-- source: #self-update sha256:ffa8eb11e9c1 -->

С `self_update = true` самостоятельная установка обновляет сама себя:
Settings › Firmware проверяет новейший релиз (`firmware/check`) и
устанавливает его (`firmware/update`). Это запрещено (`firmware/status`
`allowed: false`, `why_not`) в контейнере или дополнении Home Assistant
(обновляйте образ), когда бинарник принадлежит пакету (opkg, apk, dpkg:
обновляйте пакет) и когда его каталог недоступен на запись пользователю хаба.

1. Хаб (сборки с HTTPS) читает `release-manifest.json` релиза и проверяет
   его подпись ключами релизов, вкомпилированными в работающий бинарник
   ([release-signing.md](release-signing.ru.md)); релиз без подписи
   (сборка для разработки) не устанавливается. Он должен быть новее
   работающего (тот же — только с `reinstall`, более старый — только с
   `downgrade`).
2. Бинарник для этой архитектуры (`zigbee-rs-hub-<version>-linux-<arch>`)
   проверяется по его подписанному заявлению в `image-signatures.json`
   (репозиторий, тег, имя, размер, SHA-256) во время скачивания и должен
   быть ELF-исполняемым файлом для этой машины.
3. Если рядом со старым бинарником есть место для нового и резерва, он
   пишется туда во временный файл, синхронизируется и переименовывается
   поверх бинарника; старый остаётся как `<binary>.bak` (жёсткая ссылка),
   если места хватает на оба. Если места на два нет, но будет, когда старого
   не станет (оверлей OpenWrt), новый ждёт в `self_update_stage_dir`
   (`/tmp`, RAM) и устанавливается при перезапуске: новый бинарник,
   запущенный оттуда, удаляет старый, копирует себя на его место и
   запускает его. Отключение питания во время этого копирования (около
   секунды) оставляет без бинарника: держите файл релиза под рукой на
   таком роутере. Другой локальный пользователь не может подменить файл в
   это время: каталог бинарника должен быть доступен на запись только
   пользователю хаба (иначе обновление отклоняется), временные файлы
   создаются заново и никогда не через симлинк, ожидающая копия лежит в
   приватном каталоге, создаваемом заново в каталоге ожидания (0700; если
   в каталог ожидания могут писать другие, у него должен быть sticky-бит,
   как у `/tmp`), а открытый файл проверяется ещё раз (владелец, права,
   размер, SHA-256) перед переименованием на место, запуском (по открытому
   дескриптору) и установкой.
4. Хаб перезапускается: он делает `exec` самого себя с тем же PID, поэтому
   systemd и procd перезапуска не видят; если не удалось, он завершается, и
   менеджер служб (`Restart=on-failure`, `respawn` у procd) запускает новый
   бинарник.

Загрузке (`firmware/begin`, `chunk`, `end`, затем `hub/reboot`; сборки
MIPS, которые ничего не скачивают) нужно заявление релиза для бинарника
(`release`, как на ESP-хабах: скопируйте его из `image-signatures.json`);
без него — только с `self_update_unsigned = true` (`unauthenticated`).
Сущность обновления в Home Assistant делает то же самое (интеграция 0.13.0 или
новее). Пакет, образ контейнера и дополнение обновляются как раньше.

### OpenWrt с маленькой flash
<!-- source: #openwrt-with-little-flash sha256:49394e9b12ce -->

Бинарник (около 7 MB с мостом Matter) обычно помещается на роутер с 16 MB flash, но
свободного места на оверлее мало и оно общее с системой. Рекомендуется:

```toml
# /etc/zigbee-rs-hub/config.toml
radio = "/dev/ttyUSB0"
updates_preset = "small-flash"   # catalog by hand, device images streamed, radio firmware by upload
ota_store_mb = 0
space_reserve_kib = 1024         # what stays free on the overlay
# self_update = true             # only for a binary you installed yourself (not an opkg/apk package)
```

- Держите каталог данных на оверлее (`/etc/zigbee-rs-hub/data`) или на
  USB-флешке; `/tmp` — это RAM, он теряется при каждой перезагрузке.
- `df -h /overlay` и Settings › Updates and downloads (`disk`) показывают,
  сколько осталось; хаб отклоняет то, что не помещается, а не заполняет
  оверлей.
- С `self_update` новый бинарник, не помещающийся рядом со старым, ждёт в
  `/tmp` (роутеру нужна RAM на второй бинарник, около 7 MB) и
  устанавливается при перезапуске.

## Поведение
<!-- source: #behaviour sha256:82e1404058ae -->

- **Сигналы:** SIGTERM и SIGINT останавливают демон после сохранения реестра
  и закрытия сессии радио; SIGHUP перезапускает его на месте (конфигурация
  читается заново), как `hub/reboot` (кнопка **Reboot** в веб-интерфейсе).
  Сохранения данных он ждёт до 60 с и пишет в лог ошибку, если остановился
  без этого. Менеджер служб не должен убивать его раньше: стандартных 90 с
  systemd хватает, 10 с Docker и 5 с procd — нет ([Docker](#docker),
  [OpenWrt](#openwrt-mips-mipsel)).
- **Логи:** stderr; под systemd — с приоритетами journald, иначе со временем
  UTC. `hub/logs` (лог в веб-интерфейсе) содержит последние 64 KiB, но не
  сгенерированный API-токен: он печатается только в stderr.
- **Последовательное радио потеряно** (адаптер отключён: обрыв, EIO или ENXIO
  либо ошибки чтения 5 с): порт закрывается, и его путь открывается заново
  каждые 0,25–5 с со скоростью и управлением потоком линии; тем временем для
  бэкенда радио молчит, и его канальный уровень восстанавливается, как после
  сброса NCP, когда порт вернётся. Если радио нет `exit_on_radio_loss` (60 с),
  демон завершается с кодом 1: его снова запускают `Restart=on-failure`
  unit, политика перезапуска контейнера или сторожевой механизм дополнения
  (узел устройства в контейнере после повторного подключения может
  устареть). `hub/system` `radio.serial` сообщает о порте (`connected`,
  `reopens`, `lost_s`, `write_chunk`: байт за запись, 0 — кадры целиком).
- **TCP-радио** ведёт себя как на ESP-хабах (см. «Радио»): переподключается
  сразу после соединения, продержавшегося 30 с с корректными кадрами, иначе
  через 0,5, 1, 2 … 10 с, и предупреждает о занятом мосте; TCP keepalive (5 с
  простоя, 3 пробы с интервалом 2 с) обрывает замолчавший мост. Из-за
  потерянного TCP-радио демон никогда не завершается.
- **Отчёты о сбоях** (API 1.7, `hub/crash`): паника Rust оставляет
  `crash.json` (сообщение и его поток, сборка: версия, коммит, SHA-256
  бинарника, `boot_id` и время работы этого запуска, последние строки лога —
  без API-токена и всего, похожего на токен: значений `token`, `password`,
  `secret` или `key`, hex-строк от 24 цифр); следующий запуск сохраняет его,
  как ESP-хабы сохраняют свои (последние 3, `hub/crash/ack`,
  `hub/crash/clear`; `hub/system` `crash` {`crashed`, `records`, `unacked`};
  `maintenance` перечисляет `crash`), и удаляет файл, когда он сохранён.
  Процесс, убитый сигналом или OOM killer, отчёта не оставляет, и дампов
  ядра нет (`hub/crash/coredump` отвечает `not_found`); это есть в логе
  менеджера служб.
- **HTTP-клиенты:** заголовок запроса должен прийти целиком за 5 с, а один
  адрес держит не больше 16 соединений (ingress-прокси не считается) из 64
  одновременно обслуживаемых, 8 из которых может занять только
  ingress-прокси Home Assistant (в дополнении); остальные получают 503
  (`Retry-After: 1`). WebSocket-сессия, не прошедшая аутентификацию за 10 с,
  закрывается (1008), а сообщение или кадр больше 64 KiB закрывает свою
  сессию (1009) до чтения (клиенты отправляют запросы по несколько килобайт;
  ESP-хабы принимают кадры по 16 KiB). Запросы ждут приложения в пределах
  256 KiB на клиента и 4 MiB на всех: следующий читается, когда появляется
  место. Кадры клиенту тоже ограничены (16 MiB, 64 MiB на всех клиентов;
  снимок идёт фрагментами по 64 KiB по мере того, как клиент их забирает):
  клиент, отставший сильнее, закрывается (1013 `too far behind`) и
  подписывается снова (`Resources::HOST`,
  [device-support.md](device-support.ru.md) 14.1 «Flow control»).
- **`hub/info` `maintenance`:** `logs`, `reboot`, `crash`, `token_rotate`
  (если токен не задан в конфигурации), `updates`, возможности бэкенда и
  `mqtt`; `firmware` — только когда разрешено
  [самообновление](#самообновление) (иначе хаб обновляет пакет, образ или
  дополнение: `firmware/status` объясняет почему, остальные `firmware/*`
  отвечают `unsupported`). Нет в Linux: `ncp_update` для радио, которое не
  является NCP zigbee-rs (`ncp/status` сообщает о радио, бэкенде и `link`
  удалённого радио; обновляйте радио прошивальщиком производителя; NCP
  zigbee-rs на USB обновляется по своему каналу, если не задано
  `ncp_updates = "off"`: [ncp-update.md](ncp-update.ru.md)), `radio` (радио
  задаётся конфигурацией), `wifi`, `mode` (нет режимов загрузки, режима
  моста, ROM-загрузчика, сброса через GPIO и PTA-сосуществования: это всё
  для плат ESP).
- **mDNS:** хаб себя не объявляет, как и на ESP-хабах: интеграция
  настраивается по адресу (или через discovery дополнения). Он только
  запрашивает имя `….local` TCP-радио (см. «Радио»), а его мост Matter
  отвечает за свои службы Matter ([мост Matter](#мост-matter)).

## Сравнение с ESP-хабами
<!-- source: #compared-with-the-esp-hubs sha256:72aa06b66a79 -->

У хаба для Linux нет ограничений по flash и RAM, поэтому в его сборках есть
все функции приложения, которые не зависят от платы ESP:

| Функция | ESP-хабы | Linux |
|---|---|---|
| Движок устройств, реестр, автоматизации, группы, веб-интерфейс, WebSocket API (интеграция Home Assistant) | во всех образах | да |
| Мост MQTT (темы, совместимые с Zigbee2MQTT, MQTT discovery Home Assistant; обычный TCP) | во всех образах с `mqtt` | да |
| Мост Matter | только `zrh-pr2-matter` (экспериментально) | да, включён по умолчанию ([мост Matter](#мост-matter)) |
| Сервер OTA устройств Zigbee и хранилище образов | сервер везде, хранилище на 8 MB+ | да (`ota_store_mb`) |
| Бэкап и восстановление сети, миграция из Zigbee2MQTT/ZHA | да | да |
| Полный банк каталога, его собственная загрузка, веб-инструменты (`/zdefc/`) | образы 8 MB+ | да (сборки MIPS: без собственной загрузки, [#364](https://github.com/faronov/zigbee-rs-hub/issues/364)) |
| Карта сети, здоровье сети, картинки устройств | все образы (образы Thread BR на 4 MB — без дополнений здоровья) | да |
| Report a problem, консоль ZCL/Tuya (режим разработчика) | образы 8 MB+ (кроме GW90-TI) | да |
| Радио | своё радио платы, удалённое по TCP | ZRHP, EZSP, ZNP и ZiGate на последовательном порту или по TCP |
| Обновление прошивки радио | ZRHP; радио TI и EFR32 на шлюзах | только ZRHP ([#362](https://github.com/faronov/zigbee-rs-hub/issues/362)) |
| Green Power | с радио zigbee-rs — все образы; с EmberZNet и Z-Stack — образы для 16 MB флеша | да, но не с ZiGate; радио Z-Stack нужен роутер с прокси Green Power рядом с устройствами |
| API, объявленный через mDNS (`_zigbee-rs-hub._tcp`) | во всех образах, кроме `zrh-gw03` | нет: discovery через Supervisor у дополнения, файл службы Avahi (выше) ([#361](https://github.com/faronov/zigbee-rs-hub/issues/361)) |
| Отчёты о сбоях | записи о паниках и дампы ядра | записи о паниках (без дампов ядра) |
| Собственное обновление прошивки хаба (подписанное онлайн-обновление) | да | отдельный бинарник, если включено ([Самообновление](#самообновление)); иначе хаб обновляет пакет, образ или дополнение |
| Wi-Fi, режимы загрузки, режим моста, сброс через GPIO, PTA-сосуществование, последовательная консоль | зависит от платы | неприменимо |

## Сборка
<!-- source: #build sha256:ee97f749d03e -->

```sh
cargo build -p zigbee-rs-hub                       # this machine (macOS works too)
cargo run -p zigbee-rs-hub -- --radio sim --sim-devices --data-dir target/hub-data --listen 127.0.0.1:8080
# Release binaries: static musl through cargo-zigbuild (pip install ziglang cargo-zigbuild)
cargo zigbuild -p zigbee-rs-hub --profile linux --locked --target aarch64-unknown-linux-musl
# MIPS (tier 3): nightly, the standard library built, no simulator
cargo +nightly zigbuild -p zigbee-rs-hub --profile linux --locked --no-default-features --features matter \
  --target mipsel-unknown-linux-musl -Zbuild-std=std,panic_abort
```

Снимки веб-интерфейса (`docs/images/ui/`, getting-started.ru.md › «Снимки экрана») делаются
этой сборкой на симулированном радио: `python3 tools/screenshots.py`
(Python с `playwright` и `pillow`; `pngquant` и `oxipng`, если установлены)
собирает демон, запускает его на `127.0.0.1` с новым каталогом данных в
`target/screenshots/`, восстанавливает резервную копию с вымышленными
параметрами сети (PAN ID 0x1A2B, extended PAN ID 0011223344556677), даёт
имена симулированным устройствам и снимает каждый экран; страницу, на которой
видны имя хоста, пользователь, домашний каталог, IP-адреса, токен API или
сегодняшняя дата, он не сохраняет. Запускайте его заново после изменений
веб-интерфейса (`--only map,health` — только некоторые экраны;
`--cargo "cargo +stable"`).
