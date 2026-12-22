[English](zigate-gateways.md) | **Русский**
<!-- source: zigate-gateways.md sha256:e3b0c44298fc -->

# Тестовый комплект: хаб на шлюзах с JN5169
<!-- source: #test-kit-the-hub-on-jn5169-gateways sha256:c4e8c6c4c335 -->

Для тестировщиков: хаб для Linux (один статический бинарник armv7 с
бэкендом ZiGate) и координаторные образы **Hub NCP** для JN5169 на шлюзах
i.MX6ULL с [OpenLumi](https://openlumi.github.io/) (OpenWrt): Xiaomi
Gateway EU **DGNWG05LM** (`lumi.gateway.mieu01`) и Aqara Hub **ZHWG11LM**.
Всё ниже набирается в оболочке шлюза (SSH под root). Тот же бинарник
работает на любом Linux armv7 с ZiGate на последовательном порту или за
`ser2net`.

**Статус: тестовая сборка, не релиз; ни на одном из шлюзов не
запускалась.** С этим хабом работал один модуль JN5169 (без PA/LNA, на
USB-UART, хаб на macOS) с образом Hub NCP: сессия; принятие сети,
оставшейся в EEPROM; резервная копия с ключами; разрешение входа, входы,
уходы, повторные входы; опрос сетевой розетки и двух спящих пультов;
запросы в очереди к спящему пульту, ушедшие при его следующем кадре;
события кнопок двух пультов; переключения розетки из хаба (62–83 мс);
кнопка RESET; отключение и подключение USB-адаптера (дважды с
исправлением: новая сессия не позже чем через 0,35 с). Образы содержат
три исправления прошивки по итогам этого прогона. Не проверено: шлюзы
OpenLumi, `jnflash` с этими образами, мощность на выходе (ограничения —
из таблиц вариантов), групповые команды и широковещание, ночь трафика.
Подробности: [zigate-backend.ru.md](zigate-backend.ru.md) (Прогон на
железе) в репозитории хаба.

## Комплект
<!-- source: #kit sha256:38ed4cf3325e -->

| Файл | Что |
|---|---|
| `zigbee-rs-hub-<версия>-linux-armv7` | хаб: статический (musl), armv7 hard-float, 6,9 МБ; версия кончается на `-zigate-test.N` |
| `jn5169-hub-ncp-*.bin` | образы радио, названные по плате (таблица ниже) |
| `zigate-gateways.md`, `zigate-gateways.ru.md` | это руководство |
| `SHA256SUMS` | контрольные суммы |

## Какой образ для какого шлюза
<!-- source: #which-image-for-which-gateway sha256:4d39d746b18b -->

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
> (перегрузка). `cat /tmp/sysinfo/board_name` показывает
> `xiaomi,dgnwg05lm` или `aqara,zhwg11lm`.

## Перед началом
<!-- source: #before-you-start sha256:91c165d4ccbc -->

- **Существующая сеть.** Координаторный образ ZiGate хранит сеть в EEPROM
  JN5169. Без `--erasepdm` образ Hub NCP продолжит её: хаб примет её как
  свою, устройства останутся в сети, хаб их покажет; опросите каждое
  заново в веб-интерфейсе. С `--erasepdm` все устройства придётся
  сопрягать заново; он нужен, если на радио было что-то кроме координатора
  ZiGate (Lumi-Router, образ производителя).
- **Роль роутера пропадает**: шлюз с Lumi-Router становится координатором
  своей сети.
- **Резервной копии прошивки радио нет**: программатор OpenLumi не читает
  флеш-память, а защищённые от чтения JN5169 вообще отказывают в чтении.
  Исходную прошивку радио от производителя может быть невозможно вернуть;
  путь назад — публичный образ (ниже).
- **Ресурсы**: `free -m` (хаб занимал 7–10 МБ RAM с несколькими
  устройствами), `df -h /overlay` (бинарник 6,9 МБ и около 6 МБ данных).

## Шаги
<!-- source: #steps sha256:24ea6b4df30d -->

1. **Скопируйте** хаб и образ своей платы (с компьютера; у Dropbear в
   OpenWrt нет SFTP, отсюда `-O`):

   ```sh
   scp -O zigbee-rs-hub-*-linux-armv7 jn5169-hub-ncp-DGNWG05LM-JN5169_M00_ETSI.bin root@ШЛЮЗ:/tmp/
   ```

   На шлюзе сверьте с `SHA256SUMS`: `sha256sum /tmp/zigbee-rs-hub-* /tmp/jn5169-*.bin`.

2. **Остановите всё, что держит `/dev/ttymxc1`** (то, что установлено:
   `ls /etc/init.d`), и не давайте ему запускаться при загрузке:

   ```sh
   /etc/init.d/zigbee2mqtt stop; /etc/init.d/zigbee2mqtt disable
   /etc/init.d/zesp32 stop;      /etc/init.d/zesp32 disable
   /etc/init.d/homeassistant stop   # ZHA: или удалите её интеграцию ZiGate
   for f in /proc/[0-9]*/fd/*; do [ "$(readlink $f)" = /dev/ttymxc1 ] && echo $f; done
   ```

   Последняя строка не должна ничего вывести (она называет
   `/proc/PID/fd/N` того, кто держит порт).

3. **Прошейте** `jnflash` из OpenLumi (пакет `jntools`, есть в образах
   шлюзов):

   ```sh
   jnflash /tmp/jn5169-hub-ncp-DGNWG05LM-JN5169_M00_ETSI.bin              # сеть сохраняется
   jnflash /tmp/jn5169-hub-ncp-DGNWG05LM-JN5169_M00_ETSI.bin --erasepdm   # сеть стирается
   ```

   `jnflash` работает с `/dev/ttymxc1` (`PORT=` — другой порт), держит
   вывод программирования JN5169 (GPIO 40) в нуле, даёт импульс сброса
   (GPIO 41), пишет через `jnprogrammer` (флеш-память сначала стирается) и
   сбрасывает чип в новый образ — и после неудачной записи тоже.
   `--erasepdm` стирает EEPROM после успешной записи. Записанное не
   читается обратно.

4. **Проверьте** (только чтение):

   ```sh
   chmod +x /tmp/zigbee-rs-hub-*-linux-armv7
   /tmp/zigbee-rs-hub-*-linux-armv7 --radio /dev/ttymxc1 --backend zigate --probe
   ```

   Ожидается: `"hub_abi": "1.0"`, `"rf_module": "JN5169_M00_ETSI"` (или
   `"ZHWG11LM_SKY66112"`), `"found": "ZiGate 3.23 with the Hub NCP ABI 1.0 …"`.
   *stock* в `found`: записи не было. Нет ответа: порт ещё кто-то держит
   или чип ждёт в загрузчике (прошейте ещё раз).

5. **Запустите** на переднем плане, с данными в постоянной памяти:

   ```sh
   cp /tmp/zigbee-rs-hub-*-linux-armv7 /usr/bin/zigbee-rs-hub
   mkdir -p /etc/zigbee-rs-hub/data
   zigbee-rs-hub --radio /dev/ttymxc1 --backend zigate --data-dir /etc/zigbee-rs-hub/data \
     --matter false --log-level debug 2>&1 | tee /tmp/hub.log
   ```

   При первом запуске он печатает токен API (он же в
   `/etc/zigbee-rs-hub/data/token`). Ctrl-C останавливает его.

6. **Откройте** `http://ШЛЮЗ:8080/`, введите токен, затем: сеть (принятая
   или созданная), Permit join, сопряжение устройства, его страница
   (опрос, сущности, команды).

По желанию — **запуск при загрузке** (procd; вывод в
`logread -e zigbee-rs-hub`):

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
<!-- source: #what-to-send-back sha256:49e8c1db7946 -->

- Шлюз, файл образа, `cat /etc/openwrt_release`, `free -m`,
  `df -h /overlay`, вывод `--probe`.
- `/tmp/hub.log` (или `logread -e zigbee-rs-hub`); `--log-level trace`
  добавляет каждый кадр радио. Кадры ключей укорочены, сетевого ключа в
  журнале нет; IEEE-адреса устройств есть.
- Что делали, ожидали и увидели, со временем; карточку Diagnostics
  веб-интерфейса (Refresh, затем Logs); для устройства, которое ведёт себя
  не так, — Report device support на его странице.

## Путь назад
<!-- source: #way-back sha256:f3e8629c2e17 -->

Сначала остановите хаб (Ctrl-C или `/etc/init.d/zigbee-rs-hub disable` и
`stop`).

- **Прошивка ZiGate 3.24 от OpenLumi**
  ([`ZigbeeNodeControlBridge_JN5169_COORDINATOR_115200.bin`](https://github.com/openlumi/ZiGate/releases/tag/20260908-0737--4764))
  для zigbee2mqtt, ZHA или Zesp: `jnflash FILE` (сеть сохраняется) или
  `jnflash FILE --erasepdm`.
- **Lumi-Router 26.10.0**
  ([релизы](https://github.com/igorlistopad/Lumi-Router-JN5169/releases/tag/26.10.0)):
  `LumiRouter-DGNWG05LM.bin` или `LumiRouter-ZHWG11LM.bin` с
  `--erasepdm`, затем подключите его к другой сети.
- Исходная прошивка радио от производителя: только из резервной копии,
  которую удалось прочитать, а инструменты OpenLumi её не делают.
