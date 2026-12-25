**English** | [Русский](mqtt.ru.md)

# MQTT (Zigbee2MQTT-compatible)

You do not need MQTT for Home Assistant: the
[Home Assistant integration](home-assistant.md) talks to the hub directly.
MQTT is optional, for tools that speak Zigbee2MQTT's format.

The hub can publish its devices on an MQTT broker with **Zigbee2MQTT's
topics and payloads**, so tools built for Zigbee2MQTT work with it:
Node-RED (`node-red-contrib-zigbee2mqtt`), ioBroker, openHAB, Home
Assistant's MQTT discovery, scripts. `crates/hub-mqtt` is a client of the
hub's own WebSocket API (an in-process session), so it sees what the web
UI and the HA integration see.

- **Plain MQTT 3.1.1 over TCP, no TLS** (esp-mqtt's SSL and WebSocket
  transports are compiled out; the hub's only TLS is its catalog
  download): use a broker on your LAN
  (mosquitto, the HA add-on …), optionally with a user name and password.
- **Settings**: web UI → Settings → MQTT, or the API (`mqtt/config/get`,
  `mqtt/config/set`, `mqtt/status`; device-support 14.10); stored in NVS.
  Off until enabled. Broker host/port, client ID (default
  `zigbee-rs-hub-<6 hex of the coordinator IEEE>`), credentials, base
  topic (`zigbee2mqtt`), keepalive, HA discovery and its prefix
  (`homeassistant`), retained states/availability, QoS.
- **Anonymous or with a login**: empty user name and password fields
  connect anonymously (the CONNECT carries neither; a password without a
  user name is not sent). Many brokers refuse anonymous clients:
  Mosquitto 2.x unless `allow_anonymous true`, and **Home Assistant's
  Mosquitto add-on always** — its log then shows `received null username
  or password for unpwd check` and `… disconnected: not authorised.` For
  the add-on, create a Home Assistant user (Settings → People → Users;
  not `homeassistant` or `addons`) or an entry in the add-on's `logins`,
  and enter it in the hub. `mqtt/status` `last_error` says why a
  connection failed: `connection refused: not authorized` (CONNACK 5),
  `connection refused: bad user name or password` (CONNACK 4), `the broker
  closed the connection after CONNECT (it may require a user name and
  password)` (closed without a CONNACK); the web UI adds a hint when an
  anonymous client is refused. Checked on the lab S3 (main 21354727): an
  anonymous connect to the Home Assistant add-on shows `connection
  refused: not authorized`.
- **Topics**: `<base>/<friendly_name>` (JSON state, keys = Zigbee2MQTT
  expose names: `temperature`, `humidity`, `battery`, `voltage` (mV),
  `state` `ON`/`OFF`, `brightness` 0–254, `color_temp` (mired), `color`,
  `action`, `linkquality` …), `…/set` and `…/get` (also `…/set/<property>`
  and endpoint forms like `state_l1` or `<name>/l1/set`),
  `…/availability` (`{"state":"online"}`), `bridge/state` (retained,
  LWT `offline`), `bridge/info`, `bridge/devices` (with `definition` and
  `exposes`), `bridge/event` (joined, interview, leave), `bridge/logging`,
  `bridge/request/permit_join`, `…/device/rename`, `…/device/remove`,
  `…/health_check` with `bridge/response/…` and transaction IDs. Groups:
  later.
- **Friendly names** are the hub device names (unique-suffixed if two are
  equal); renaming anywhere (MQTT, web UI, HA) clears the old retained
  topics, like Zigbee2MQTT.
- **Home Assistant**: use **either** the hub's integration
  ([ha-zigbee-rs-hub](https://github.com/faronov/ha-zigbee-rs-hub)) **or**
  MQTT discovery (opt-in), not both
  — each creates the same devices. Discovery follows Zigbee2MQTT
  (`unique_id` `<ieee>_<object>_<base>`, availability via `bridge/state`
  and the device topic).
- **Robustness**: reconnect with backoff (1–60 s), everything republished
  after a reconnect or an HA restart (`homeassistant/status`), outgoing
  messages rendered lazily into a byte-bounded queue (12 KB without PSRAM),
  `bridge/devices` without exposes beyond 16 KB on boards without PSRAM,
  which start the bridge only with at least 64 KB of free internal heap
  (`mqtt/status` state `low_memory` until then).
- **Desktop**: `hubctl --sim --sim-z2m-devices serve --mqtt HOST[:PORT]
  [--mqtt-discovery] [--mqtt-base T] [--mqtt-user U --mqtt-password P]
  [--mqtt-settings FILE]` runs the bridge with four simulated devices;
  `hubctl mqtt-broker` is a small broker for tests (not for production).
- **Firmware**: both **4 MB and 8 MB images** select cargo feature `mqtt`
  through `tools/build-hub-firmware.sh`; the release manifest lists it
  for each image. Builds without it answer `mqtt/*` with `unsupported`.
  Release 0.2.0 included MQTT only in 8 MB images.
  `mqtt` uses ESP-IDF's esp-mqtt; `mqtt-lite` (an option, in no standard image)
  the bridge's own MQTT client on lwIP sockets (esp-mqtt links esp-tls and
  the mbedtls TLS layer even for plain TCP; −62 KB). Size: +240 KB (the
  bridge ~180 KB, esp-mqtt with esp-tls/mbedtls ~62 KB). Static RAM +1.5 KB. At run time, only when
  enabled: the bridge thread (16 KB stack), esp-mqtt's task (5 KB stack)
  with 2 KB of buffers and up to 8 KB of QoS 1 outbox, the queue (≤ 12 KB
  without PSRAM), the device model (3.4 KB per device measured on a 64-bit
  host, `crates/hub-mqtt/tests/heap.rs`; less on the S3) and, briefly, pieces
  of the API snapshot (4 KB each without PSRAM, as a WebSocket client's), which
  the bridge takes over one record at a time.
