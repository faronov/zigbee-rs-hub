[English](zigate-gateways.md) | **Русский**
<!-- source: zigate-gateways.md sha256:e3b0c44298fc -->

# Тестовый комплект: хаб на шлюзах с JN5169
<!-- source: #test-kit-the-hub-on-jn5169-gateways sha256:279714d1707c -->

Комплект для тестировщиков: хаб для Linux (статический бинарник armv7 с
бэкендом ZiGate) и координаторные образы **Hub NCP** для JN5169 на шлюзах
i.MX6ULL с [OpenLumi](https://openlumi.github.io/) (OpenWrt): Xiaomi
Gateway EU **DGNWG05LM** (`lumi.gateway.mieu01`) и Aqara Hub **ZHWG11LM**.
Тот же бинарник работает на любом Linux armv7 с ZiGate на последовательном
порту или за `ser2net` ([zigate-backend.ru.md](zigate-backend.ru.md)).

**Статус: тестовая сборка.** Ни на одном из шлюзов она не запускалась.
С хабом работал один модуль JN5169 (без PA/LNA, на USB-UART, хаб на
macOS) с образом Hub NCP: сессия, принятие сети, оставшейся в EEPROM,
резервная копия с ключами, разрешение входа, входы и уходы, опрос розетки
и двух спящих пультов, запросы ZCL и ZDO и отчёты, кнопка RESET,
отключение и подключение USB-адаптера
([прогон на железе](zigate-backend.ru.md#прогон-на-железе)). Образы
комплекта содержат исправления по итогам этого прогона; на железе они
ещё не запускались.

Содержание: [Комплект](#комплект) · [Какой образ](#какой-образ) ·
[Перед началом](#перед-началом) · [Прошивка](#прошивка) ·
[Запуск хаба](#запуск-хаба) · [Что прислать](#что-прислать) ·
[Путь назад](#путь-назад)

## Комплект
<!-- source: #kit sha256:fe440b2b03d7 -->

| Файл | Что |
|---|---|
| `zigbee-rs-hub-<версия>-linux-armv7` | хаб, статический (musl), armv7 hard-float; версия кончается на `-zigate-test.N` |
| `jn5169-hub-ncp-DGNWG05LM-JN5169_M00_ETSI.bin` | DGNWG05LM (без усилителя) |
| `jn5169-hub-ncp-ZHWG11LM-ZHWG11LM_SKY66112.bin` | ZHWG11LM (усилитель SKY66112) |
| `jn5169-hub-ncp-module-JN5169_M00_ETSI.bin` | модуль или стик JN5169 без PA/LNA в ЕС (тот же образ, что для DGNWG05LM) |
| `jn5169-hub-ncp-module-LEGACY.bin` | радионастройки стокового ZiGate (образ, на котором шёл прогон на железе) |
| `docs/` | это руководство, страница бэкенда и руководство хаба для Linux (`linux.md`), на английском и русском |
| `SHA256SUMS`, `STATUS.md` | контрольные суммы; что проверено |

## Какой образ
<!-- source: #which-image sha256:092529b0fe07 -->

Образ задаёт ограничения мощности передачи и линии управления усилителем
(FEM) одной платы. Образ с FEM на плате без него может управлять
линиями, подключёнными к чему-то другому; образ без FEM на плате с FEM
оставляет его выключенным: радио глухое и немое или перегружает FEM.

| Плата | Радио | Образ | Ограничение |
|---|---|---|---|
| Xiaomi DGNWG05LM | JN5169 без FEM | `…-DGNWG05LM-JN5169_M00_ETSI.bin` | +8 дБм (NXP JN5169-001-M00, ETSI) |
| Aqara ZHWG11LM | JN5169 + SKY66112 | `…-ZHWG11LM-ZHWG11LM_SKY66112.bin` | JN5169 −2 дБм, канал 26 −10 дБм; FEM включён |
| ZiGate v1, модуль JN5169 без PA/LNA (ЕС) | JN5169 | `…-module-JN5169_M00_ETSI.bin` | +8 дБм |
| то же, радионастройки стокового ZiGate | JN5169 | `…-module-LEGACY.bin` | без ограничения модуля: максимум самого чипа (+10 дБм); стоковый вызов, режим высокой мощности NXP для JN5168-M05 (модуль с PA), линии FEM включены |
| GTW360 и другие Linux armv7 | своё радио (nRF52840, CC2652 в известных GTW360) | никакой: ZiGate по USB или через `ser2net` | |

Другая плата с JN5169: соберите образ её варианта
(`docs/RF_MODULE_VARIANTS.md` в
[zigate-jn5169-firmware](https://github.com/faronov/zigate-jn5169-firmware)).

## Перед началом
<!-- source: #before-you-start sha256:cefdda65e45b -->

- На шлюзе **OpenLumi** и root по SSH. У обоих шлюзов i.MX6ULL (armv7),
  256 МиБ RAM и 256 МиБ NAND; JN5169 на `/dev/ttymxc1`. Хаб с несколькими
  устройствами занимал около 12 МБ RAM на роутерах MIPS
  ([linux.ru.md](linux.ru.md#openwrt-mips-mipsel)); на этих шлюзах ещё не
  измерено (`free -m`, `top`).
- **Место во флеш-памяти**: бинарник (`ls -l`) и каталог данных: 1,2 МБ,
  каталог определений 1 МиБ и хранилище OTA 4 МиБ (`ota_store_mb = 0` —
  без него). Держите его в постоянной памяти (`/etc/zigbee-rs-hub/data`
  на overlay или USB-флешка), не в `/tmp` (это RAM). `df -h /overlay`.
- **Существующая сеть.** Координаторный образ ZiGate хранит сеть в EEPROM
  JN5169. Если прошить без её стирания, образ Hub NCP продолжит эту сеть:
  хаб с новым каталогом данных примет её как свою, устройства останутся в
  сети, а хаб покажет известные радио устройства; опросите каждое заново в
  веб-интерфейсе (записи другой программы не переносятся). С `--erasepdm`
  сеть стирается: все устройства придётся сопрягать заново.
- **Роль роутера пропадает.** Шлюз с Lumi-Router (роутер в сети другого
  координатора) становится координатором своей сети: его прежняя сеть
  теряет этот роутер.
- **Резервной копии прошивки радио нет.** У программатора OpenLumi нет
  чтения, а защищённые от чтения JN5169 вообще отказывают в чтении:
  исходную прошивку JN5169 от производителя может быть невозможно
  вернуть. Путь назад — публичный образ ([Путь назад](#путь-назад)).

## Прошивка
<!-- source: #flash sha256:fa17f8560641 -->

1. Остановите всё, что держит UART, и не давайте ему запускаться после
   перезагрузки (то, что установлено; `ls /etc/init.d`):

   ```sh
   /etc/init.d/zigbee2mqtt stop;   /etc/init.d/zigbee2mqtt disable
   /etc/init.d/zesp32 stop;        /etc/init.d/zesp32 disable
   /etc/init.d/homeassistant stop  # ZHA; или удалите её интеграцию ZiGate
   ls -l /proc/[0-9]*/fd 2>/dev/null | grep ttymxc1   # пусто
   ```

2. Скопируйте образ в `/tmp` и проверьте его:
   `sha256sum /tmp/jn5169-hub-ncp-….bin` против `SHA256SUMS`.

3. Прошейте `jnflash` из OpenLumi (пакет `jntools`):

   ```sh
   jnflash /tmp/jn5169-hub-ncp-DGNWG05LM-JN5169_M00_ETSI.bin              # сеть сохраняется
   jnflash /tmp/jn5169-hub-ncp-DGNWG05LM-JN5169_M00_ETSI.bin --erasepdm   # сеть стирается
   ```

   `jnflash` (shell-скрипт, `PORT` по умолчанию `/dev/ttymxc1`) держит
   вывод программирования JN5169 (GPIO 40, MISO) в нуле, импульсом сброса
   (GPIO 41) переводит чип в ROM-загрузчик, запускает
   `jnprogrammer -s $PORT -f FILE -V 2` (38400 бод, затем 1000000 бод для
   записи; флеш-память сначала стирается), затем поднимает GPIO 40 и
   сбрасывает чип в новый образ — и после неудачной записи тоже.
   `--erasepdm` (`jnprogrammer --eraseeeprom`) стирает EEPROM после
   успешной записи. Записанное не читается обратно. `--erasepdm` нужен,
   если на радио было что-то кроме координатора ZiGate (Lumi-Router, образ
   производителя), или для новой сети.

4. Проверьте хабом (он только читает, ничего не записывает):

   ```sh
   chmod +x zigbee-rs-hub-*-linux-armv7
   ./zigbee-rs-hub-*-linux-armv7 --radio /dev/ttymxc1 --backend zigate --probe
   ```

   Ожидается: `"hub_abi": "1.0"`, в `"rf_module"` — вариант платы
   (`JN5169_M00_ETSI`, `ZHWG11LM_SKY66112` или `LEGACY`), в `"found"` —
   `ZiGate 3.23 with the Hub NCP ABI 1.0 …`. Если в `found` сказано
   *stock*, записи не было. Нет ответа: порт ещё кто-то держит или чип
   ждёт в загрузчике (прошейте ещё раз).

## Запуск хаба
<!-- source: #run-the-hub sha256:a22bb6dc84e3 -->

```sh
mkdir -p /etc/zigbee-rs-hub/data
cp zigbee-rs-hub-*-linux-armv7 /usr/bin/zigbee-rs-hub
cat > /etc/zigbee-rs-hub/config.toml <<'EOF'
radio = "/dev/ttymxc1"
backend = "zigate"
baud = 115200
data_dir = "/etc/zigbee-rs-hub/data"
log_level = "debug"
matter = false                  # если не проверяете мост Matter
# updates_preset = "small-flash" # маленький overlay: ничего не скачивается само
# ota_store_mb = 0
EOF
zigbee-rs-hub --config /etc/zigbee-rs-hub/config.toml 2>&1 | tee /tmp/hub.log
```

Первый запуск печатает токен API (он же в
`/etc/zigbee-rs-hub/data/token`). Откройте `http://<шлюз>:8080/`, введите
токен, затем: сеть (принятая или созданная на новом радио), Permit join,
сопряжение устройства, его страница (опрос, сущности, команды).
Самообновление хаба не включайте (`self_update` остаётся `false`): релиз
заменил бы тестовую сборку сборкой без бэкенда ZiGate. Для запуска при
загрузке возьмите скрипт procd из [linux.ru.md](linux.ru.md#openwrt-mips-mipsel)
с этим бинарником.

## Что прислать
<!-- source: #what-to-send-back sha256:fe3031c9fcea -->

- Плату, файл образа, версию OpenLumi (`cat /etc/openwrt_release`),
  `free -m`, `df -h /overlay`.
- Вывод `--probe` и `/tmp/hub.log` (с `log_level = "trace"` там же каждый
  кадр радио; кадры ключей укорочены, сетевого ключа там нет; IEEE-адреса
  устройств есть).
- Что делали, что ожидали, что произошло, со временем.
- Карточку Diagnostics веб-интерфейса (Refresh, затем Logs) текстом; для
  устройства, которое ведёт себя не так, — Report device support на его
  странице.

## Путь назад
<!-- source: #way-back sha256:f0d6a5675924 -->

- **Прошивка ZiGate 3.24 от OpenLumi**
  ([`ZigbeeNodeControlBridge_JN5169_COORDINATOR_115200.bin`](https://github.com/openlumi/ZiGate/releases/tag/20260908-0737--4764))
  для zigbee2mqtt, ZHA или Zesp: `jnflash FILE` сохраняет сеть,
  `jnflash FILE --erasepdm` стирает её. Каталог данных хаба ей не нужен.
- **Lumi-Router 26.10.0** (шлюз как роутер в другой сети,
  [релизы](https://github.com/igorlistopad/Lumi-Router-JN5169/releases/tag/26.10.0)):
  `LumiRouter-DGNWG05LM.bin` или `LumiRouter-ZHWG11LM.bin` с
  `--erasepdm`, затем подключите его к другой сети.
- Исходная прошивка радио от производителя: только из резервной копии,
  которую удалось прочитать, а инструменты OpenLumi её не делают.
