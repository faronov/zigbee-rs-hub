[English](zigate-gateways.md) | **Русский**
<!-- source: zigate-gateways.md sha256:e3b0c44298fc -->

# Тестовый комплект: хаб на шлюзах с JN5169
<!-- source: #test-kit-the-hub-on-jn5169-gateways sha256:88bc6cdce382 -->

Для тестировщиков: хаб для Linux (один статический бинарник armv7 с
бэкендом ZiGate), инструмент резервного копирования радио и координаторные
образы **Hub NCP** для JN5169 на шлюзах
i.MX6ULL с [OpenLumi](https://openlumi.github.io/) (OpenWrt): Xiaomi
Gateway EU **DGNWG05LM** (`lumi.gateway.mieu01`) и Aqara Hub **ZHWG11LM**.
Это этап 2; сначала идёт этап 1, резервная копия радио только для
чтения: [zigate-gateways-backup.ru.md](zigate-gateways-backup.ru.md).
Всё ниже набирается в оболочке шлюза (SSH под root). Тот же бинарник
работает на любом Linux armv7 с ZiGate на последовательном порту или за
`ser2net`.

> **На радио заменяется всё.** Прошивка стирает всю флеш-память радио,
> а эти шаги всегда стирают и его EEPROM (постоянные данные): старой
> прошивки радио и сети, которая в ней была, больше нет, все устройства
> придётся сопрягать заново. Сначала сделайте резервную копию (ниже):
> это единственный путь назад к старой прошивке и сети. Защищённый от
> чтения JN5169 прочитать нельзя; тогда копии нет, и образ производителя
> может быть невозможно вернуть (инструмент скажет об этом до каких-либо
> изменений). Радио шлюза становится координатором: шлюз, работавший
> роутером (Lumi-Router), перестаёт маршрутизировать для своей прежней
> сети.

**Статус: тестовая сборка, не релиз; ни на одном из шлюзов не
запускалась.** С этим хабом работал один модуль JN5169 (без PA/LNA, на
USB-UART, хаб на macOS) с образом Hub NCP: сессия; принятие сети,
оставшейся в EEPROM; резервная копия с ключами; разрешение входа, входы,
уходы, повторные входы; опрос сетевой розетки и двух спящих пультов;
запросы в очереди к спящему пульту, ушедшие при его следующем кадре;
события кнопок двух пультов; переключения розетки из хаба (62–83 мс);
кнопка RESET; отключение и подключение USB-адаптера (дважды с
исправлением: новая сессия не позже чем через 0,35 с); модуль, прошитый
более ранней сборкой образа `JN5169_M00_ETSI`, до исправлений проверки
сохранённого состояния (вся флеш-память стёрта, программатором hwlab): сеть поднята в первом же сеансе, ключи выгружены,
розетка и оба пульта работают. Не проверено:
шлюзы OpenLumi, `jnflash`, `jn516x-tool` на железе (он работал только с
имитацией загрузчика), мощность на выходе (ограничения — из таблиц
вариантов), групповые команды и широковещание. Подробности:
[zigate-backend.ru.md](zigate-backend.ru.md) (Прогон на железе) в
репозитории хаба.

## Комплект
<!-- source: #kit sha256:9e563e712456 -->

| Файл | Что |
|---|---|
| `zigbee-rs-hub-<версия>-linux-armv7` | хаб: статический (musl), armv7 hard-float, 6,9 МБ; версия кончается на `-zigate-test.N` |
| `jn5169-hub-ncp-*.bin` | образы радио, названные по плате (таблица ниже) |
| `jn516x-tool-linux-armv7` | делает резервную копию радио (флеш-память и EEPROM), сверяет, прошивает и восстанавливает; статический, 3,5 МБ; исходник: [hwlab](https://github.com/faronov/hwlab) `cmd/jn516x-tool` |
| `zigate-gateways.md`, `zigate-gateways.ru.md` | это руководство |
| `SHA256SUMS` | контрольные суммы |

## Какой образ для какого шлюза
<!-- source: #which-image-for-which-gateway sha256:f9612f71a9f1 -->

| Шлюз | Радио | Образ | Ограничение мощности |
|---|---|---|---|
| **Xiaomi DGNWG05LM** | JN5169 без усилителя | **`jn5169-hub-ncp-DGNWG05LM-JN5169_M00_ETSI.bin`** | +8 дБм (NXP JN5169-001-M00, ETSI), линии FEM выключены |
| **Aqara ZHWG11LM** | JN5169 + усилитель SKY66112 | **`jn5169-hub-ncp-ZHWG11LM-ZHWG11LM_SKY66112.bin`** | JN5169 −2 дБм, канал 26 −10 дБм; FEM включён |
| ZiGate v1, модуль или стик JN5169 без PA/LNA (ЕС) | JN5169 | `jn5169-hub-ncp-module-JN5169_M00_ETSI.bin` (те же байты, что для DGNWG05LM) | +8 дБм |
| то же, радионастройки стокового ZiGate | JN5169 | `jn5169-hub-ncp-module-LEGACY.bin` | своего нет (максимум чипа +10 дБм); вызов высокой мощности NXP для JN5168-M05, линии FEM включены |
| GTW360 и другие устройства armv7 | своё радио (nRF52840 или CC2652 в известных GTW360) | никакой: ZiGate по USB или через `ser2net` | |

> **Не путайте образы с усилителем и без.** Образ ZHWG11LM управляет
> линиями SKY66112; на плате без этого усилителя эти линии идут к тому,
> что там подключено. Остальные образы оставляют усилитель выключенным: на
> ZHWG11LM радио глухое и немое, а LEGACY управляет им без ограничения
> (перегрузка). Раздел каждого шлюза ниже сначала проверяет плату.

## Перед началом
<!-- source: #before-you-start sha256:53f7d45a6fee -->

- `which jnflash jnprogrammer`: оба есть (пакет OpenLumi `jntools`). Его
  версия, для отчёта: `opkg list-installed jntools` (OpenLumi 22.03,
  23.05) или `apk list -I jntools` (24.10, 25.12). С `0.11-2` `jnflash`
  всегда завершается с кодом 0: об успехе говорит только его вывод.
- Ресурсы: `free -m` (хаб занимал 7–10 МБ RAM с несколькими
  устройствами), `df -h /overlay` (бинарник 6,9 МБ и около 6 МБ данных).
- **Скопируйте** хаб и образ своей платы с компьютера (у Dropbear в
  OpenWrt нет SFTP, отсюда `-O`):

  ```sh
  scp -O zigbee-rs-hub-*-linux-armv7 jn516x-tool-linux-armv7 jn5169-hub-ncp-ПЛАТА-*.bin root@ШЛЮЗ:/tmp/
  ```

- **Остановите всё, что держит `/dev/ttymxc1`** (то, что установлено:
  `ls /etc/init.d`), и не давайте ему запускаться при загрузке:

  ```sh
  /etc/init.d/zigbee2mqtt stop; /etc/init.d/zigbee2mqtt disable
  /etc/init.d/zesp32 stop;      /etc/init.d/zesp32 disable
  /etc/init.d/homeassistant stop   # ZHA: или удалите её интеграцию ZiGate
  for f in /proc/[0-9]*/fd/*; do [ "$(readlink $f)" = /dev/ttymxc1 ] && echo $f; done
  ```

  Последняя строка не должна ничего вывести (она называет
  `/proc/PID/fd/N` того, кто держит порт).

## Сначала резервная копия радио (этап 1)
<!-- source: #back-up-the-radio-first-stage-1 sha256:d2acc879290d -->

Этот этап — только для шлюза с **проверенной резервной копией** радио с
этапа 1 ([zigate-gateways-backup.ru.md](zigate-gateways-backup.ru.md)):
его скрипт закончил строкой `RESULT: backup complete and checked`, а копия
на вашем компьютере прошла `sha256sum -c SHA256SUMS` с суммами из его
отчёта. В копии сетевой ключ, ключи связи и счётчики кадров: **никому её не
передавайте**, и в отчёте тоже. Скопируйте её (обратно) на шлюз:

```sh
scp -O -r ./jn-backup-ДАТА root@ШЛЮЗ:/tmp/jn-backup
```

`flash` проверяет её ещё раз, прежде чем что-либо менять (этого чипа, с
EEPROM, флеш-память чипа всё ещё совпадает с ней).

## Прошивка: Xiaomi DGNWG05LM
<!-- source: #flash-xiaomi-dgnwg05lm sha256:3747ed1b5368 -->

```sh
cat /tmp/sysinfo/board_name      # должно быть xiaomi,dgnwg05lm: иначе остановитесь
echo "94c6707e51a2ab9a5607dac683afbde9f79685d6d3cdf5108bb066987997504a  /tmp/jn5169-hub-ncp-DGNWG05LM-JN5169_M00_ETSI.bin" | sha256sum -c -
```

Только после `OK` — единственная команда прошивки:

```sh
/tmp/jn516x-tool-linux-armv7 flash --backup /tmp/jn-backup /tmp/jn5169-hub-ncp-DGNWG05LM-JN5169_M00_ETSI.bin
```

## Прошивка: Aqara ZHWG11LM
<!-- source: #flash-aqara-zhwg11lm sha256:6012167fe1b1 -->

```sh
cat /tmp/sysinfo/board_name      # должно быть aqara,zhwg11lm: иначе остановитесь
echo "fa42132988c8a71666c7e114e318195bd9ab5895c798b67e973e55174af0fe05  /tmp/jn5169-hub-ncp-ZHWG11LM-ZHWG11LM_SKY66112.bin" | sha256sum -c -
```

Только после `OK` — единственная команда прошивки:

```sh
/tmp/jn516x-tool-linux-armv7 flash --backup /tmp/jn-backup /tmp/jn5169-hub-ncp-ZHWG11LM-ZHWG11LM_SKY66112.bin
```

## Что делает прошивка, успех и неудача
<!-- source: #what-the-flash-does-success-and-failure sha256:4b24d590a7d3 -->

Прежде чем что-либо менять, `flash` проверяет образ (собран для этого
чипа), плату по радионастройкам образа (образ ZHWG11LM на DGNWG05LM и
наоборот отвергается), копию (этого чипа, с EEPROM, флеш-память чипа
всё ещё совпадает с ней) и доступ к EEPROM. Затем стирает **всю**
флеш-память, стирает EEPROM (старую сеть: начало с чистого листа, все
устройства сопрягать заново), пишет образ, заголовок загрузки последним,
читает его обратно, сбрасывает чип и спрашивает у новой прошивки версию.

- **Успех**: `flashed … EEPROM erased; image read back equal` и `the new
  firmware answers: version 3.23`.
- **Отказ** (другая плата, копия другого чипа, в копии нет EEPROM,
  флеш-память изменилась после копии): ничего не изменено; пришлите вывод.
- **Ошибка после стирания или обрыв** (питание, SSH): повторите ту же
  команду. У чипа тогда нет загрузочного образа, он запускает только свой
  загрузчик (в ПЗУ), так что ничего наполовину не заработает; проверка
  копии больше не сходится со стёртой флеш-памятью, поэтому для повтора
  нужен `--no-backup` вместо `--backup …` (ваша копия остаётся путём
  назад).
- **Код выхода 5**, `the chip may still be in its bootloader`: инструмент
  не смог вернуть чип в его прошивку (GPIO): выполните `jn516x-tool info`
  ещё раз или выключите и включите шлюз.

Инструменту нужен root, он отказывается работать, пока `/dev/ttymxc1`
держит другой процесс, и запускает только расширение EEPROM из OpenLumi
(`/usr/share/iot/`, sha256 `3a703b62…`).

Запасной путь, только если инструмент не запускается: `jnflash FILE
--eraseeeprom` из OpenLumi (`--erasepdm` работает только с `jntools`
0.11-3; с 0.11-2 `jnprogrammer` его не принимает, ничего не пишет, а
обёртка всё равно завершается с кодом 0; успех — это `Success!` и
`--probe` ниже).

## Проверка и запуск хаба
<!-- source: #probe-then-run-the-hub sha256:695aa5273a1c -->

1. **Проверьте** (только чтение):

   ```sh
   chmod +x /tmp/zigbee-rs-hub-*-linux-armv7
   /tmp/zigbee-rs-hub-*-linux-armv7 --radio /dev/ttymxc1 --backend zigate --probe --probe-rf-module JN5169_M00_ETSI
   ```

   На ZHWG11LM: `--probe-rf-module ZHWG11LM_SKY66112`. Код выхода 0 и
   `"usable": true` — только для правильного образа: `"hub_abi": "1.0"`,
   `"rf_module"` этой платы, `"found": "ZiGate 3.23 with the Hub NCP ABI 1.0 …"`.
   *stock* в `found`: записи не было; прошейте ещё раз. `run --probe
   again`: радио не ответило на `HUB_INFO` (занято или загружается):
   подождите несколько секунд и спросите ещё раз.

2. **Установите** с данными в постоянной памяти и сделайте токен API
   сами, чтобы он нигде не печатался:

   ```sh
   cp /tmp/zigbee-rs-hub-*-linux-armv7 /usr/bin/zigbee-rs-hub
   umask 077; mkdir -p /etc/zigbee-rs-hub/data
   [ -s /etc/zigbee-rs-hub/data/token ] || tr -dc a-f0-9 </dev/urandom | head -c 24 >/etc/zigbee-rs-hub/data/token
   ```

3. **Запустите** на переднем плане (Ctrl-C останавливает):

   ```sh
   zigbee-rs-hub --radio /dev/ttymxc1 --backend zigate --data-dir /etc/zigbee-rs-hub/data --matter false
   ```

4. **Откройте** `http://ШЛЮЗ:8080/` и введите токен (`cat
   /etc/zigbee-rs-hub/data/token`). Страница доступна из всей локальной
   сети; каждому запросу нужен токен. Чтобы закрыть её от сети, добавьте
   `--listen 127.0.0.1` и заходите через `ssh -L 8080:127.0.0.1:8080
   root@ШЛЮЗ`. Затем: создайте сеть, Permit join, сопрягите устройство,
   его страница (опрос, сущности, команды).

По желанию — **запуск при загрузке** (procd; вывод идёт в системный
журнал — кольцевой буфер в RAM: `logread -e zigbee-rs-hub`):

```sh
cat > /etc/init.d/zigbee-rs-hub <<'EOF'
#!/bin/sh /etc/rc.common
START=99
USE_PROCD=1
start_service() {
	procd_open_instance
	procd_set_param command /usr/bin/zigbee-rs-hub --radio /dev/ttymxc1 --backend zigate --data-dir /etc/zigbee-rs-hub/data --matter false
	procd_set_param respawn 3600 5 0
	procd_set_param stdout 1
	procd_set_param stderr 1
	procd_close_instance
}
EOF
chmod +x /etc/init.d/zigbee-rs-hub
/etc/init.d/zigbee-rs-hub enable && /etc/init.d/zigbee-rs-hub start
echo /etc/zigbee-rs-hub/ >> /etc/sysupgrade.conf   # sysupgrade сохранит данные
```

Самообновление хаба не включайте (по умолчанию выключено): релиз заменил
бы тестовую сборку сборкой без бэкенда ZiGate.

## Что прислать
<!-- source: #what-to-send-back sha256:4dad36fcf070 -->

- Шлюз, файл образа, отчёт этапа 1 (`jn-backup-ДАТА.report.txt`; не саму
  копию), вывод `flash`,
  `free -m`, `df -h /overlay`, вывод `--probe`.
- Журнал: карточка Diagnostics веб-интерфейса (Refresh, затем Logs) или,
  со скриптом запуска, `logread -e zigbee-rs-hub > /tmp/zigbee-rs-hub.log`
  (ограничен кольцом системного журнала). В журнале нет ни ключей, ни
  токена (сделанный вами токен только читается); IEEE-адреса устройств в
  нём есть. Никогда не присылайте каталог `data` и его `token`. Больше
  подробностей — только по просьбе: `--log-level debug` (или `trace`:
  каждый кадр радио) в скрипте запуска, чтобы всё оставалось в
  ограниченном кольце.
- Что делали, ожидали и увидели, со временем; для устройства, которое
  ведёт себя не так, — Report device support на его странице.

## Путь назад
<!-- source: #way-back sha256:2d9eae0ea680 -->

**Своя резервная копия** возвращает старую прошивку и сеть. Сначала
остановите хаб (Ctrl-C или `/etc/init.d/zigbee-rs-hub stop` и
`disable`), скопируйте копию и инструмент в `/tmp`, затем:

```sh
/tmp/jn516x-tool-linux-armv7 restore --confirm-restore ЗАВОДСКОЙ_MAC /tmp/jn-backup
```

`ЗАВОДСКОЙ_MAC` — тот, что напечатал `info`; копия другого чипа
отвергается. Инструмент стирает всю флеш-память, пишет флеш-память и
EEPROM из копии и читает обе обратно. Старая сеть возвращается такой,
какой была в момент копии: её счётчики кадров откатываются к тому
времени, и некоторые устройства могут не слушать координатор, пока не
войдут в сеть заново. Устройств, сопряжённых с хабом за это время, в ней
нет.

Без копии (чип защищён от чтения) остаётся только публичный образ:
проверьте плату, как выше, затем одна команда с образом для **этой**
платы:

- **DGNWG05LM**: прошивка ZiGate 3.24 от OpenLumi
  ([`ZigbeeNodeControlBridge_JN5169_COORDINATOR_115200.bin`](https://github.com/openlumi/ZiGate/releases/tag/20260908-0737--4764))
  для zigbee2mqtt, ZHA или Zesp или Lumi-Router 26.10.0
  ([`LumiRouter-DGNWG05LM.bin`](https://github.com/igorlistopad/Lumi-Router-JN5169/releases/tag/26.10.0)):
  `jnflash FILE --eraseeeprom`.
- **ZHWG11LM**: Lumi-Router 26.10.0
  ([`LumiRouter-ZHWG11LM.bin`](https://github.com/igorlistopad/Lumi-Router-JN5169/releases/tag/26.10.0)),
  он настраивает свой SKY66112: `jnflash FILE --eraseeeprom`. Не ZiGate
  3.24: в ней нет настроек для этого усилителя.
- Исходная прошивка радио от производителя: только из своей резервной
  копии.
