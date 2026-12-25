[English](mqtt.md) | **Русский**
<!-- source: mqtt.md sha256:e3b0c44298fc -->

# MQTT (совместимо с Zigbee2MQTT)
<!-- source: #mqtt-zigbee2mqtt-compatible sha256:e7169dc0c712 -->

Для Home Assistant MQTT не нужен:
[интеграция Home Assistant](home-assistant.ru.md) работает с хабом напрямую.
MQTT — дополнительная возможность для программ, которые понимают формат
Zigbee2MQTT.

Хаб может публиковать свои устройства на MQTT-брокере **с топиками и
сообщениями Zigbee2MQTT**, поэтому с ним работают инструменты, сделанные
для Zigbee2MQTT: Node-RED (`node-red-contrib-zigbee2mqtt`), ioBroker,
openHAB, MQTT discovery Home Assistant, скрипты. `crates/hub-mqtt` —
клиент собственного WebSocket API хаба (сессия внутри процесса), поэтому
видит то же, что веб-интерфейс и интеграция HA.

- **Обычный MQTT 3.1.1 поверх TCP, без TLS** (транспорты SSL и WebSocket
  в esp-mqtt выключены при сборке; единственный TLS хаба — загрузка
  каталога): брокер в
  локальной сети (mosquitto, аддон HA …), по желанию с логином и паролем.
- **Настройки**: веб-интерфейс → Settings → MQTT или API
  (`mqtt/config/get`, `mqtt/config/set`, `mqtt/status`; device-support
  14.10); хранятся в NVS. Выключено, пока не включат. Хост и порт брокера,
  client ID (по умолчанию `zigbee-rs-hub-<6 hex IEEE координатора>`),
  логин/пароль, базовый топик (`zigbee2mqtt`), keepalive, discovery HA и
  его префикс (`homeassistant`), retain состояний/доступности, QoS.
- **Анонимно или с логином**: пустые поля логина и пароля — анонимное
  подключение (в CONNECT нет ни того, ни другого; пароль без логина не
  отправляется). Многие брокеры не пускают анонимных клиентов: Mosquitto
  2.x без `allow_anonymous true` и **аддон Mosquitto в Home Assistant
  всегда** — в его логе тогда `received null username or password for
  unpwd check` и `… disconnected: not authorised.` Для аддона создайте
  пользователя Home Assistant (Настройки → Люди → Пользователи; не
  `homeassistant` и не `addons`) или запись в `logins` аддона и введите
  его в хабе. `last_error` в `mqtt/status` объясняет причину:
  `connection refused: not authorized` (CONNACK 5), `connection refused:
  bad user name or password` (CONNACK 4), `the broker closed the
  connection after CONNECT (it may require a user name and password)`
  (закрыл без CONNACK); веб-интерфейс тогда показывает подсказку для
  анонимного клиента. Проверено на лабораторном S3 (main 21354727):
  анонимное подключение к аддону Home Assistant показывает `connection
  refused: not authorized`.
- **Топики**: `<base>/<friendly_name>` (состояние JSON, ключи — имена
  exposes Zigbee2MQTT: `temperature`, `humidity`, `battery`, `voltage` (мВ),
  `state` `ON`/`OFF`, `brightness` 0–254, `color_temp` (майред), `color`,
  `action`, `linkquality` …), `…/set` и `…/get` (также `…/set/<свойство>`
  и формы с endpoint вроде `state_l1` или `<имя>/l1/set`),
  `…/availability` (`{"state":"online"}`), `bridge/state` (retained, LWT
  `offline`), `bridge/info`, `bridge/devices` (с `definition` и `exposes`),
  `bridge/event` (подключение, интервью, уход), `bridge/logging`,
  `bridge/request/permit_join`, `…/device/rename`, `…/device/remove`,
  `…/health_check` с `bridge/response/…` и transaction ID. Группы — позже.
- **Friendly name** — имя устройства в хабе (с суффиксом, если два
  совпадают); переименование где угодно (MQTT, веб-интерфейс, HA) очищает
  старые retained-топики, как в Zigbee2MQTT.
- **Home Assistant**: используйте **либо** интеграцию хаба
  ([ha-zigbee-rs-hub](https://github.com/faronov/ha-zigbee-rs-hub)), **либо** MQTT discovery (включается
  явно), не оба сразу — каждый создаёт те же устройства. Discovery как у
  Zigbee2MQTT (`unique_id` `<ieee>_<object>_<base>`, доступность через
  `bridge/state` и топик устройства).
- **Надёжность**: переподключение с нарастающей паузой (1–60 с), после
  переподключения или перезапуска HA (`homeassistant/status`) всё
  публикуется заново, исходящие сообщения формируются по мере отправки в
  очередь с ограничением в байтах (12 КБ без PSRAM), `bridge/devices` без
  exposes сверх 16 КБ на платах без PSRAM; на них мост запускается только
  при свободной внутренней куче не меньше 64 КБ (до тех пор состояние
  `low_memory` в `mqtt/status`).
- **Компьютер**: `hubctl --sim --sim-z2m-devices serve --mqtt HOST[:PORT]
  [--mqtt-discovery] [--mqtt-base T] [--mqtt-user U --mqtt-password P]
  [--mqtt-settings FILE]` запускает мост с четырьмя симулированными
  устройствами; `hubctl mqtt-broker` — маленький брокер для тестов (не для
  эксплуатации).
- **Прошивка**: MQTT входит в образы **4 МБ и 8 МБ** (cargo-фича `mqtt`,
  `tools/build-hub-firmware.sh`); манифест перечисляет фичи каждого образа.
  Без фичи API отвечает на `mqtt/*` ошибкой `unsupported`. В релизе 0.2.0
  MQTT был только на 8 МБ. `mqtt` — esp-mqtt из ESP-IDF; `mqtt-lite`
  (опция, не входит в стандартные образы) — собственный MQTT-клиент моста на
  сокетах lwIP (esp-mqtt тянет esp-tls и слой TLS mbedtls даже для
  обычного TCP; −62 КБ). Размер: +240 КБ (мост ~180 КБ, esp-mqtt с
  esp-tls/mbedtls ~62 КБ). Статическая
  RAM +1,5 КБ. Во время работы, только когда включено: поток моста (стек
  16 КБ), задача esp-mqtt (стек 5 КБ) с 2 КБ буферов и до 8 КБ outbox для
  QoS 1, очередь (≤ 12 КБ без PSRAM), модель устройств (3,4 КБ на
  устройство, измерено на 64-битном компьютере,
  `crates/hub-mqtt/tests/heap.rs`; на S3 меньше) и ненадолго части снимка
  API (без PSRAM по 4 KB, как у клиента WebSocket), которые мост переносит к себе
  по одной записи.
