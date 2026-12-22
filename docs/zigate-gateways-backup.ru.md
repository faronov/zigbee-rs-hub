[English](zigate-gateways-backup.md) | **Русский**
<!-- source: zigate-gateways-backup.md sha256:e3b0c44298fc -->

# Этап 1: резервная копия радио шлюза с JN5169 (только чтение)
<!-- source: #stage-1-back-up-the-radio-of-a-jn5169-gateway-read-only sha256:74c64f02e768 -->

Для тестировщиков с Xiaomi Gateway EU **DGNWG05LM** или Aqara Hub
**ZHWG11LM** под [OpenLumi](https://openlumi.github.io/). Этот этап ничего
не меняет: небольшой инструмент читает Zigbee-чип шлюза (JN5169) и
сохраняет полную его копию: прошивку (флеш-память) и сеть (EEPROM). Он
выясняет, можно ли вообще сделать копию на этих шлюзах, а копия — ваш путь
назад, прежде чем этап 2 (хаб zigbee-rs и его прошивка радио) что-либо
заменит.

**Статус: инструмент работал только с имитацией чипа, ни разу на шлюзе:
это и проверяет данный этап.**

## Что он делает и чего не делает
<!-- source: #what-it-does-and-does-not-do sha256:da9bfbcf01a5 -->

- `jn516x-tool-readonly-linux-armv7` (статический armv7, 3,5 МБ;
  исходник: [hwlab](https://github.com/faronov/hwlab) `cmd/jn516x-tool`,
  собран с `-tags jn516x_readonly`) умеет только `info`, `backup`,
  `verify` и `check`. В этой сборке нет ни стирания, ни записи
  флеш-памяти или EEPROM, ни восстановления.
- Чтобы говорить с чипом, он сбрасывает его в загрузчик через GPIO 40 и
  41, как `jnflash` из OpenLumi, а в конце сбрасывает обратно в прошивку.
  На это время Zigbee-сеть не в эфире (`info` — несколько секунд,
  `backup` — около минуты по оценке, на шлюзе ещё не замерялось) и
  возвращается такой, какой была.
- EEPROM читается через `FlashProgrammerExtension_JN5169.bin` от NXP,
  который пакет OpenLumi `jntools` ставит в `/usr/share/iot/`; в
  комплекте его нет.

## Шаги
<!-- source: #steps sha256:3799f156b0bc -->

Всё в оболочке шлюза (SSH под root), кроме шагов 1 и 7.

1. **Скопируйте** инструмент (с компьютера; у Dropbear в OpenWrt нет
   SFTP, отсюда `-O`):

   ```sh
   scp -O jn516x-tool-readonly-linux-armv7 root@ШЛЮЗ:/tmp/
   ```

2. **Проверьте** его и сделайте исполняемым:

   ```sh
   echo "49665635902b0882708bb95ff1d26f26962500088da8ac3e37f662251abea524  /tmp/jn516x-tool-readonly-linux-armv7" | sha256sum -c -
   chmod +x /tmp/jn516x-tool-readonly-linux-armv7
   ```

3. **Остановите всё, что держит порт чипа `/dev/ttymxc1`** (то, что
   установлено: `ls /etc/init.d`). Пока порт кто-то держит, инструмент не
   запустится.

   ```sh
   /etc/init.d/zigbee2mqtt stop
   /etc/init.d/zesp32 stop
   /etc/init.d/homeassistant stop   # если ZHA работает с ZiGate
   ```

4. **Info** (только чтение):

   ```sh
   /tmp/jn516x-tool-readonly-linux-armv7 info
   ```

   `protection level 0 (no protection)` и `backup possible` — продолжайте.
   `level 1` — чип защищён от чтения, копия невозможна. Пришлите вывод и
   на этом остановитесь.

5. **Backup**, затем **verify** (третье чтение, сравнение с копией):

   ```sh
   /tmp/jn516x-tool-readonly-linux-armv7 backup /tmp/jn-backup
   /tmp/jn516x-tool-readonly-linux-armv7 verify /tmp/jn-backup
   ```

   Копия читает флеш-память дважды и EEPROM дважды и сохраняет их, только
   если оба чтения совпали, с манифестом и `SHA256SUMS`. Без EEPROM она не
   делается (инструмент скажет почему, например нет расширения в
   `/usr/share/iot/`): пришлите этот вывод; копия только флеш-памяти
   (`--eeprom off`) — не путь назад.

6. **Запустите** то, что остановили на шаге 3 (`/etc/init.d/zigbee2mqtt
   start` и т. д.). Шлюз работает как раньше.

7. **Скопируйте копию со шлюза** (`/tmp` — это RAM, после перезагрузки её
   не будет) и проверьте копию на компьютере:

   ```sh
   scp -O -r root@ШЛЮЗ:/tmp/jn-backup ./jn-backup-ШЛЮЗ
   cd jn-backup-ШЛЮЗ && sha256sum -c SHA256SUMS     # macOS: shasum -a 256 -c SHA256SUMS
   ```

   Храните её надёжно. В ней сетевой ключ, ключи связи и счётчики кадров:
   **никому её не передавайте**, и в отчёте тоже.

## Что прислать
<!-- source: #what-to-send-back sha256:05dcebd48999 -->

Текстовый вывод шагов 4 и 5 (не файлы копии), результат `sha256sum -c` из
шага 7 и:

```sh
cat /tmp/sysinfo/board_name /etc/openwrt_release
opkg list-installed jntools 2>/dev/null || apk list -I jntools
ls -l /usr/share/iot/
```

## Если что-то не так
<!-- source: #when-something-fails sha256:8e7601c8c5bd -->

| Сообщение, код выхода | Значение |
|---|---|
| `… is held by PID (имя)` | Этот процесс ещё держит порт: остановите его и повторите |
| `cannot check which processes hold …` | Запущено не от root: запустите от root |
| `no answer from the JN516x bootloader` | Чип не запустил загрузчик: пришлите вывод |
| код 3, `read protected` | На этом чипе копия невозможна: пришлите вывод |
| `the EEPROM (the network) is not reachable` | Нет расширения NXP: пришлите `ls -l /usr/share/iot/` |
| `the two … reads disagree` | Линия ненадёжна на 1 МБод: повторите с `--baud 38400` |
| `the chip may still be in its bootloader` | Запустите `info` ещё раз или перезагрузите шлюз; пришлите вывод |
