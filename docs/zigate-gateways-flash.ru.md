[English](zigate-gateways-flash.md) | **Русский**
<!-- source: zigate-gateways-flash.md sha256:e3b0c44298fc -->

# Тестовый комплект: хаб на шлюзах с JN5169 (прошивка без резервной копии)
<!-- source: #test-kit-the-hub-on-jn5169-gateways-flash-without-a-backup sha256:cb07c9088df1 -->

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

> **В хабе — только «Create network».** В этой тестовой сборке никогда не
> используйте «Back up and reset», запрос ERASE или `network/reset`: их
> исправлений в ней ещё нет. После прошивки в радио нет сети, и «Create
> network» — всё, что нужно.

**Статус: тестовая сборка, не релиз; ни на одном из шлюзов она не
запускалась.** Один модуль JN5169 без усилителя работал с образом
`JN5169_M00_ETSI` и этим хабом (хаб на macOS): сессия, резервная копия с
ключами, входы в сеть, опросы, сетевая розетка и спящие пульты, ночной
прогон. Не проверено: шлюзы с OpenLumi, `jn516x-tool` на настоящем железе
(он работал только с симулятором загрузчика), выходная мощность радио
(пределы — из таблиц вариантов).

## Комплект
<!-- source: #kit sha256:1835245a0415 -->

| Файл | Что |
|---|---|
| `zigbee-rs-hub-<версия>-linux-armv7` | хаб: статический (musl), armv7 hard-float, 7,0 МБ |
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
<!-- source: #stop-the-radios-services sha256:fdd2547bd2c5 -->

Сначала **один раз** запишите, какие службы работали и какие запускаются
при загрузке (запись ложится в `/root`, она переживает перезапуск; если
запись уже есть, блок ничего не делает):

```sh
if [ ! -e /root/zrh-services ]; then
  rm -f /root/zrh-services.new; ok=yes
  for s in zigbee2mqtt zesp32 homeassistant; do
    [ -x /etc/init.d/$s ] || continue
    j=$(ubus call service list "{\"name\":\"$s\"}") || { ok=no; break; }
    r=no; echo "$j" | grep -q '"running": true' && r=yes
    e=no; /etc/init.d/$s enabled && e=yes
    echo "$s $r $e" >> /root/zrh-services.new || { ok=no; break; }
  done
  [ $ok = yes ] && echo "# complete" >> /root/zrh-services.new && mv /root/zrh-services.new /root/zrh-services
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
`/etc/init.d/homeassistant stop; /etc/init.d/homeassistant disable`; затем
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
<!-- source: #flash-xiaomi-dgnwg05lm sha256:3a618a0bcb76 -->

```sh
cat /tmp/sysinfo/board_name      # должно быть xiaomi,dgnwg05lm: иначе остановитесь
/tmp/jn516x-tool-linux-armv7 flash --no-backup --sha256 bef68eaec3e3de87d440a066d85400dd37c7514db28b05c7398e5feb6bb844f3 /tmp/jn5169-hub-ncp-DGNWG05LM-JN5169_M00_ETSI.bin
```

## Прошивка: Aqara ZHWG11LM
<!-- source: #flash-aqara-zhwg11lm sha256:ff9c6c147dc7 -->

```sh
cat /tmp/sysinfo/board_name      # должно быть aqara,zhwg11lm: иначе остановитесь
/tmp/jn516x-tool-linux-armv7 flash --no-backup --sha256 ae8f2fe52de0fa44a33823d2b7c8da5383fadb1d68dc6aa2f84588a042ef8360 /tmp/jn5169-hub-ncp-ZHWG11LM-ZHWG11LM_SKY66112.bin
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
<!-- source: #probe-then-run-the-hub sha256:5c514472198a -->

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
   root@ШЛЮЗ`. Затем: «Create network» (только это, см. начало),
   Permit join, сопрягите устройство,
   его страница (опрос, сущности, команды).

По желанию — **запуск при загрузке** (procd; вывод идёт в системный
журнал — кольцевой буфер в RAM: `logread -e zigbee-rs-hub`). Он слушает
только loopback (`--listen 127.0.0.1`: страницу открывайте через `ssh -L`);
уберите этот параметр, только если страница должна быть доступна из
локальной сети (с токеном):

```sh
cat > /etc/init.d/zigbee-rs-hub <<'EOF'
#!/bin/sh /etc/rc.common
START=99
USE_PROCD=1
start_service() {
	procd_open_instance
	procd_set_param command /usr/bin/zigbee-rs-hub --radio /dev/ttymxc1 --backend zigate --data-dir /etc/zigbee-rs-hub/data --matter false --listen 127.0.0.1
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
<!-- source: #leaving-the-test sha256:bb22d02836c0 -->

Пути назад к старой прошивке радио нет (копии нет). Чтобы выйти,
остановите хаб (Ctrl-C или `/etc/init.d/zigbee-rs-hub stop` и `disable`).
Публичные образы радио есть вне этого руководства, их прошивают
собственными средствами OpenLumi: DGNWG05LM — прошивка ZiGate 3.24 от
OpenLumi или Lumi-Router; ZHWG11LM — только Lumi-Router (он настраивает
свой SKY66112), никогда не ZiGate 3.24, в которой нет настроек для этого
усилителя. Затем верните записанные службы:

```sh
grep -qx '# complete' /root/zrh-services && while read s r e; do [ "$s" = "#" ] && continue; if [ "$e" = yes ]; then /etc/init.d/$s enable; else /etc/init.d/$s disable; fi; [ "$r" = yes ] && /etc/init.d/$s start; done < /root/zrh-services
```
