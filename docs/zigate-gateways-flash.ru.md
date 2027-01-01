[English](zigate-gateways-flash.md) | **Русский**
<!-- source: zigate-gateways-flash.md sha256:e3b0c44298fc -->

# Тестовый комплект: хаб на шлюзах с JN5169 (прошивка без резервной копии)
<!-- source: #test-kit-the-hub-on-jn5169-gateways-flash-without-a-backup sha256:9947c2ce1e5f -->

Для тестировщиков с сетью Zigbee, которую **не жалко потерять**: хаб для
Linux (один статический бинарник armv7 с бэкендом ZiGate), инструмент,
который прошивает радио, и образы координатора JN5169 **Hub NCP** для
шлюзов на i.MX6ULL с [OpenLumi](https://openlumi.github.io/) (OpenWrt):
Xiaomi Gateway EU **DGNWG05LM** (`lumi.gateway.mieu01`) и Aqara Hub
**ZHWG11LM**. Всё набирается в оболочке шлюза (SSH под root).

> **Пути назад нет.** Прошивка стирает всю флеш-память радио и его EEPROM:
> старой прошивки радио и её сети больше нет, все устройства придётся
> сопрягать заново, и это руководство не делает резервной копии. Нужен путь
> назад к прошивке производителя? Сначала сделайте резервную копию этапа 1
> только для чтения ([zigate-gateways-backup.ru.md](zigate-gateways-backup.ru.md))
> и идите по [zigate-gateways.ru.md](zigate-gateways.ru.md). Шлюз, работавший
> роутером (Lumi-Router), перестаёт маршрутизировать для своей прежней сети.

> **Сеть в хабе.** После прошивки в радио нет сети: Devices › Network ›
> **Create network**. Чтобы позже заменить сеть: Settings › New network,
> введите `RESET`, **Back up and reset**, подтвердите (страница сначала
> сохраняет резервную копию и отправляет токен показанной сети; сеть,
> изменившаяся тем временем, отклоняется). Если радио хранит сеть, но не
> запускает её, страница попросит ввести `ERASE`.

**Статус: хаб из релиза 0.7.6; ни на одном из шлюзов он не
запускался.** Один модуль JN5169 без усилителя работал с более ранним
образом `JN5169_M00_ETSI` и этим хабом (хаб на macOS): сессия, резервная
копия с ключами, входы в сеть, опросы, сетевая розетка и спящие пульты,
ночной прогон. В образах этого комплекта есть исправления для других
хостов ZiGate и для сети другой прошивки в EEPROM. Образ
`JN5169_M00_ETSI` из этого комплекта затем работал на том же модуле,
записанный поверх его сохранённой сети: сеть сохранилась, пульты,
Zigbee2MQTT и zigpy-zigate из ZHA на нём. Образ `ZHWG11LM_SKY66112` на
железе не работал. Не проверено: шлюзы с OpenLumi, `jn516x-tool` на настоящем железе
(он работал только с симулятором загрузчика), выходная мощность радио
(пределы — из таблиц вариантов).

## Комплект
<!-- source: #kit sha256:dfab56a5bade -->

Скачайте `zigbee-rs-jn5169-gateways-flash-0.7.6-rc2.zip` из
[предварительного выпуска Hub NCP 1.0 rc2](https://github.com/faronov/zigate-jn5169-firmware/releases/tag/hub-ncp-1.0-rc2)
и распакуйте. В нём:

| Файл | Что |
|---|---|
| `zigbee-rs-hub-<версия>-linux-armv7` | хаб: официальный бинарник релиза (статический, musl, armv7 hard-float, 7,0 МБ), как он опубликован с подписью |
| `jn516x-tool-linux-armv7` | прошивает радио (и читает его: `info`); статический, 3,5 МБ; из [hwlab](https://github.com/faronov/hwlab), коммит `b7de0e7` (`cmd/jn516x-tool`), sha256 `3e3443eca40e55fa05d03973225bc27cce83f2ad2f0a8bc7e95c910479e6af2b` |
| `jn5169-hub-ncp-DGNWG05LM-JN5169_M00_ETSI.bin` | образ для DGNWG05LM (JN5169 без усилителя, +8 дБм, ETSI) |
| `jn5169-hub-ncp-ZHWG11LM-ZHWG11LM_SKY66112.bin` | образ для ZHWG11LM (усилитель SKY66112 включён, его пределы) |
| `zigate-gateways-flash.md`, `.ru.md` | это руководство |
| `LICENSES.md`, `LICENSE-APACHE`, `LICENSE-MIT` (хаб), `LICENSE-MIT-hwlab` (инструмент) | лицензии этих файлов |
| `THIRD-PARTY-NOTICES.md`, `COPYRIGHT-library.html` | тексты лицензий и уведомлений всего, что в них входит (крейты, модули Go, musl, стандартная библиотека Rust, исходники прошивки) |
| `SHA256SUMS` | контрольные суммы |

Только эти два шлюза. **Никогда не путайте образы:** образ ZHWG11LM
управляет линиями усилителя, которых у DGNWG05LM нет; другой образ
оставляет усилитель ZHWG11LM выключенным (радио глухое и немое).
Инструмент отвергает образ не той платы, а каждая команда прошивки сначала
проверяет плату.

**Время:** около 30 минут на всё; сама прошивка — минута-две (оценка:
она проверялась только с симулятором загрузчика).

## Перед началом
<!-- source: #before-you-start sha256:ccd5f50927bf -->

- `ls -l /usr/share/iot/FlashProgrammerExtension_JN5169.bin`: файл есть
  (пакет OpenLumi `jntools`; через него инструмент стирает EEPROM).
- Ресурсы: `free -m` (хаб занимал 7–10 МБ RAM), `df -h /overlay` (7,0 МБ
  и около 6 МБ данных).
- **Проверьте комплект на компьютере** (`sha256sum -c SHA256SUMS`; macOS:
  `shasum -a 256 -c SHA256SUMS`), затем скопируйте хаб, инструмент, образ
  своей платы и `SHA256SUMS` (у Dropbear в OpenWrt нет SFTP, отсюда `-O`):

  ```sh
  scp -O zigbee-rs-hub-*-linux-armv7 jn516x-tool-linux-armv7 jn5169-hub-ncp-ПЛАТА-*.bin SHA256SUMS root@ШЛЮЗ:/tmp/
  ```

  На шлюзе проверьте хаб и инструмент ещё раз и сделайте их исполняемыми
  (образ проверяет сам `flash` по сумме из своей команды):

  ```sh
  cd /tmp && grep -E ' (zigbee-rs-hub-.*-linux-armv7|jn516x-tool-linux-armv7)$' SHA256SUMS | sha256sum -c - && chmod +x zigbee-rs-hub-*-linux-armv7 jn516x-tool-linux-armv7
  ```

  Обе строки должны сказать `OK`; иначе скопируйте заново.

## Остановите службы радио
<!-- source: #stop-the-radios-services sha256:08cbf423ef32 -->

Сначала **один раз** запишите, какие службы работали и какие запускаются
при загрузке (запись ложится в `/root`, она переживает перезапуск; если
полная запись уже есть, блок ничего не делает):

```sh
if ! grep -qx '# complete' /root/zrh-services 2>/dev/null; then
  ok=yes
  : > /root/zrh-services.new || ok=no
  for s in zigbee2mqtt zesp32 homeassistant; do
    [ -x /etc/init.d/$s ] || continue
    j=$(ubus call service list "{\"name\":\"$s\"}") || { ok=no; break; }
    r=no; echo "$j" | grep -q '"running": true' && r=yes
    e=no; /etc/init.d/$s enabled && e=yes
    echo "$s $r $e" >> /root/zrh-services.new || { ok=no; break; }
  done
  [ "$ok" = yes ] && echo "# complete" >> /root/zrh-services.new &&
    sync && mv /root/zrh-services.new /root/zrh-services && sync
fi
grep -qx '# complete' /root/zrh-services 2>/dev/null && cat /root/zrh-services || echo "NO RECORD: do not go on (run this block again)"
```

Блок печатает запись: каждая строка — служба, работала ли она, была ли
включена при загрузке, и последней `# complete`. Запись пишется во
временный файл и переименовывается, только если все запросы прошли, так
что обрыв или неудачный запрос никогда не оставляют неполную запись
первой. `NO RECORD` — выполните блок ещё раз; ничего не остановлено. Только
тогда остановите службы Zigbee, не давайте им запускаться и найдите, кто
ещё держит порт (без полной записи строка остановки ничего не делает):

```sh
grep -qx '# complete' /root/zrh-services && for s in zigbee2mqtt zesp32; do [ -x /etc/init.d/$s ] && { /etc/init.d/$s stop; /etc/init.d/$s disable; }; done
for f in /proc/[0-9]*/fd/*; do [ "$(readlink $f)" = /dev/ttymxc1 ] && p=${f#/proc/} && echo "PID ${p%%/*}: $(tr '\0' ' ' < /proc/${p%%/*}/cmdline)"; done
```

Последняя строка не должна ничего вывести. Только если она называет Home
Assistant (`hass` или `python3` с `homeassistant`), радио использует ZHA:
удалите интеграцию ZHA и перезапустите Home Assistant либо
`grep -qx '# complete' /root/zrh-services && { /etc/init.d/homeassistant stop; /etc/init.d/homeassistant disable; }`; затем
выполните строку проверки снова. Если она называет что-то другое —
остановитесь здесь. Чтобы отказаться до прошивки, верните каждую
записанную службу как было:

```sh
grep -qx '# complete' /root/zrh-services && while read s r e; do [ "$s" = "#" ] && continue; if [ "$e" = yes ]; then /etc/init.d/$s enable; else /etc/init.d/$s disable; fi; [ "$r" = yes ] && /etc/init.d/$s start; done < /root/zrh-services
```

## Сначала посмотрите
<!-- source: #look-first sha256:7d429a38a2b0 -->

```sh
/tmp/jn516x-tool-linux-armv7 info
```

Он называет чип (JN5169), его MAC, защищён ли он от чтения, и приложение.
Он ничего не меняет. Сохраните вывод для отчёта.

## Прошивка: Xiaomi DGNWG05LM
<!-- source: #flash-xiaomi-dgnwg05lm sha256:de990be9d438 -->

```sh
cat /tmp/sysinfo/board_name      # должно быть xiaomi,dgnwg05lm: иначе остановитесь
/tmp/jn516x-tool-linux-armv7 flash --no-backup --sha256 a9082f2a5a4bde4c858173a0167a7a692817671c8ff1a3195b5440c3c9c7ce38 /tmp/jn5169-hub-ncp-DGNWG05LM-JN5169_M00_ETSI.bin
```

## Прошивка: Aqara ZHWG11LM
<!-- source: #flash-aqara-zhwg11lm sha256:f20594c05699 -->

```sh
cat /tmp/sysinfo/board_name      # должно быть aqara,zhwg11lm: иначе остановитесь
/tmp/jn516x-tool-linux-armv7 flash --no-backup --sha256 cf58895662892e904f49ced00b5b41b396a81077f78dcfa5d610453a0b4aa145 /tmp/jn5169-hub-ncp-ZHWG11LM-ZHWG11LM_SKY66112.bin
```

## Что делает прошивка, успех и неудача
<!-- source: #what-the-flash-does-success-and-failure sha256:cbf080cdbfbc -->

Прежде чем что-либо менять, инструмент проверяет образ (его SHA-256,
полнота по его собственному заголовку, собран для этого чипа), плату по
радионастройкам образа и доступ к EEPROM. Затем стирает всю флеш-память и
EEPROM, пишет образ, заголовок загрузки последним, читает его обратно,
сбрасывает чип и спрашивает у новой прошивки версию.

- **Успех**: `flashed … EEPROM erased; image read back equal` и `the new
  firmware answers: version 3.23`. Защищённое от чтения радио прочитать
  обратно нельзя: строка кончается на `NOT read back (read protected)`, и
  единственной проверкой служит проба ниже (она проверяет интерфейс и
  вариант радио платы, а не байты образа).
- **Запись закончилась, но вопрос о версии не дождался ответа** (`image
  read back equal`, затем `the image may not start`): сначала выполните
  пробу этой платы (ниже). `"usable": true` — продолжайте. Что-то другое —
  выполните ту же команду прошивки ещё раз; снова то же — остановитесь и
  пришлите выводы.
- **Отказ** (другая плата, другой файл, нет расширения): ничего не
  изменено; пришлите вывод.
- **Обрыв, ошибка или пропало питание**: оставьте службы остановленными
  (не возвращайте их, ничего не запускайте на `/dev/ttymxc1`) и выполняйте
  ту же команду прошивки, пока она не закончится строкой `image read back
  equal` (после перезапуска `/tmp` пуст: скопируйте и проверьте комплект,
  как в разделе *Перед началом*, и проверьте, что `/dev/ttymxc1` никто не
  держит). Что бы ни оставила в радио оборванная запись, следующая
  прошивка сначала стирает его целиком.
- **Код выхода 5**, `the chip may still be in its bootloader`: инструмент
  не смог вернуть чип в его прошивку (GPIO): выполните `info` ещё раз или
  выключите и включите шлюз.

Инструменту нужен root, он отказывается работать, пока `/dev/ttymxc1`
держит другой процесс, и запускает только расширение EEPROM из OpenLumi
(sha256 `3a703b62…`). Если он вообще не запускается, остановитесь и
пришлите его вывод.

## Проверка и запуск хаба
<!-- source: #probe-then-run-the-hub sha256:da37cbf8fd09 -->

1. **Проверьте** (только чтение):

   На **DGNWG05LM**:

   ```sh
   /tmp/zigbee-rs-hub-*-linux-armv7 --radio /dev/ttymxc1 --backend zigate --probe --probe-rf-module JN5169_M00_ETSI
   ```

   На **ZHWG11LM**:

   ```sh
   /tmp/zigbee-rs-hub-*-linux-armv7 --radio /dev/ttymxc1 --backend zigate --probe --probe-rf-module ZHWG11LM_SKY66112
   ```

   Код выхода 0 и
   `"usable": true` — только для правильного образа: `"hub_abi": "1.0"`,
   `"rf_module"` этой платы, `"found": "ZiGate 3.23 with the Hub NCP ABI 1.0 …"`.
   Проба проверяет интерфейс, его возможности и вариант радио, а не байты
   образа: их проверила строка прошивки `image read back equal`.
   *stock* в `found`: работает другая прошивка, прошивки не было;
   выполните команду прошивки ещё раз. `run --probe again`: радио не ответило на `HUB_INFO` (занято или загружается):
   подождите несколько секунд и спросите ещё раз.

2. **Установите** с данными в постоянной памяти и сделайте токен API
   сами, чтобы он нигде не печатался:

   ```sh
   cp /tmp/zigbee-rs-hub-*-linux-armv7 /usr/bin/zigbee-rs-hub
   umask 077; mkdir -p /etc/zigbee-rs-hub/data
   [ -s /etc/zigbee-rs-hub/data/token ] || tr -dc a-f0-9 </dev/urandom 2>/dev/null | head -c 24 >/etc/zigbee-rs-hub/data/token
   ```

3. **Запустите** его один раз на переднем плане (Ctrl-C останавливает):

   ```sh
   zigbee-rs-hub --radio /dev/ttymxc1 --backend zigate --data-dir /etc/zigbee-rs-hub/data --matter false
   ```

   Откройте `http://ШЛЮЗ:8080/` и введите токен (`cat
   /etc/zigbee-rs-hub/data/token`). Страница доступна из всей локальной
   сети; каждому запросу нужен токен. Затем: Devices › Network › «Create
   network», Permit join, сопрягите устройство, его страница (опрос,
   сущности, команды). Остановите хаб клавишами Ctrl-C.

4. **Запуск при загрузке** (procd). Хаб слушает локальную сеть, как при
   запуске выше, с токеном; его вывод идёт в системный журнал — кольцевой
   буфер в RAM (`logread -e zigbee-rs-hub`):

```sh
cat > /etc/init.d/zigbee-rs-hub <<'EOF'
#!/bin/sh /etc/rc.common
START=99
USE_PROCD=1
start_service() {
	procd_open_instance
	procd_set_param command /usr/bin/zigbee-rs-hub --radio /dev/ttymxc1 --backend zigate --data-dir /etc/zigbee-rs-hub/data --matter false
	procd_set_param respawn 3600 5 0
	# Time to save the data at a stop (procd's default is 5 s).
	procd_set_param term_timeout 75
	procd_set_param stdout 1
	procd_set_param stderr 1
	procd_close_instance
}
EOF
chmod +x /etc/init.d/zigbee-rs-hub
/etc/init.d/zigbee-rs-hub enable && /etc/init.d/zigbee-rs-hub start
grep -qx /etc/zigbee-rs-hub/ /etc/sysupgrade.conf || echo /etc/zigbee-rs-hub/ >> /etc/sysupgrade.conf
```

Хаб запускается при каждой загрузке и снова после сбоя; последняя
строка сохраняет данные при sysupgrade. Чтобы закрыть страницу от
локальной сети, добавьте в командную строку `--listen 127.0.0.1` и
открывайте её через `ssh -L 8080:127.0.0.1:8080 root@ШЛЮЗ`.

5. **Home Assistant** (по желанию): установите интеграцию *zigbee-rs hub*
   (HACS, свой репозиторий `https://github.com/faronov/ha-zigbee-rs-hub`),
   затем Settings › Devices & services › Add integration › zigbee-rs hub:
   адрес шлюза, порт `8080` и токен.

**Обновления.** Хаб в этом комплекте — официальный бинарник релиза 0.7.6
для armv7; в нём есть бэкенд ZiGate, как и в следующих релизах.
Самообновление (Settings › Firmware) по умолчанию выключено: чтобы
включить его, добавьте в командную строку `--self-update true`. Хаб
скачивает подписанный релиз; если в overlay нет места для двух
бинарников, новый ждёт в `/tmp` и заменяет `/usr/bin/zigbee-rs-hub` при
перезапуске (сбой питания во время этого копирования, около секунды,
оставляет без бинарника: держите файл релиза под рукой). Вручную:
`/etc/init.d/zigbee-rs-hub stop`, скопируйте поверх
`/usr/bin/zigbee-rs-hub` файл `zigbee-rs-hub-<версия>-linux-armv7` нового
релиза (проверенный по его `SHA256SUMS`), `/etc/init.d/zigbee-rs-hub start`.

## Что прислать
<!-- source: #what-to-send-back sha256:a2159762b8cf -->

- Шлюз, файл образа, выводы `info` и `flash`, `free -m`, `df -h /overlay`,
  вывод `--probe`.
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

## Как выйти из теста
<!-- source: #leaving-the-test sha256:da53e1b31cff -->

Пути назад к самой старой прошивке радио нет (копии нет). Чтобы выйти,
остановите хаб и отключите его запуск:

```sh
/etc/init.d/zigbee-rs-hub stop; /etc/init.d/zigbee-rs-hub disable
```

**Назад к прошивке ZiGate от OpenLumi** (только DGNWG05LM), собственными
средствами OpenLumi, как на её странице про Zigbee2MQTT
([openlumi.github.io](https://openlumi.github.io/zigbee2mqtt.html)): её
образ ZiGate 3.24 (перед прошивкой проверяется по SHA-256), затем
стирание его постоянных данных (сеть этого теста пропадает; Zigbee2MQTT
создаст новую):

```sh
wget https://github.com/openlumi/ZiGate/releases/download/20260908-0737--4764/ZigbeeNodeControlBridge_JN5169_COORDINATOR_115200.bin -O /tmp/zigate.bin
echo "f27441dcb06a1915444c02a4125c504b076475b9dc13abad8608f7ab2f890ceb  /tmp/zigate.bin" | sha256sum -c - && jnflash /tmp/zigate.bin && jntool erase_pdm
```

**ZHWG11LM** берёт только Lumi-Router (он настраивает свой SKY66112; см.
страницы OpenLumi), никогда не образ ZiGate, в котором нет настроек для
этого усилителя. Затем верните записанные службы:

```sh
grep -qx '# complete' /root/zrh-services && while read s r e; do [ "$s" = "#" ] && continue; if [ "$e" = yes ]; then /etc/init.d/$s enable; else /etc/init.d/$s disable; fi; [ "$r" = yes ] && /etc/init.d/$s start; done < /root/zrh-services
```
