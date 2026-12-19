[English](api.md) | **Русский**
<!-- source: api.md sha256:e3b0c44298fc -->

# RFC 0002, приложение A: эскиз API и документа переноса
<!-- source: #rfc-0002-appendix-a-api-and-transfer-document-sketch sha256:0bf45822e65c -->

> **Статус: черновик, ненормативный документ.** Эскиз для обсуждения, а не
> контракт API. Имена, поля и ошибки могут измениться; реализующие pull
> requests определяют их в
> [`api/schema/zrh-api-1.schema.json`](../../../api/schema/zrh-api-1.schema.json)
> и [docs/api.ru.md](../../api.ru.md). Все добавления аддитивны в пределах
> major 1 API. Основной текст: [RFC 0002](../0002-device-migration-between-hubs.ru.md).

Соглашения — как в WebSocket API хаба (`docs/device-support.md` §14.1):
запросы `{"id", "type", …}`, результаты
`{"id", "type": "result", "success", "result" | "error": {"code", "message"}}`,
события по подпискам. Новая тема: `migration`. Всё здесь — **[P]**.

## A.1 Фаза 1
<!-- source: #a1-phase-1 sha256:8feb011f18fd -->

### Идентичность и возможности
<!-- source: #identity-and-capabilities sha256:8c495a562b1a -->

| Тип | Изменение |
|---|---|
| `hub/info` | добавляет `hub_id` (32 hex, случайный, сохраняется; новый после сброса хаба) и `migration` `{version: 1, allow_list: "native" \| "install_code_only" \| "emulated" \| "none", entry_kinds: ["install_code", "well_known"], max_inflight, epoch}` (RFC §5.2) |
| `auth_ok` | `features` получает `migration` при `migration.version` ≥ 1 |
| событие `device_removed` | добавляет `reason` (`removed`, `left`, `moved`) и для `moved` — `to: {hub_id, name}` |
| событие `device_added` | добавляет `migrated_from: {hub_id, job}` |

### Хаб-источник (A)
<!-- source: #source-hub-a sha256:b7213bd93d3c -->

| Тип | Параметры | Результат |
|---|---|---|
| `migration/plan` | `devices`, `target` `{hub_id}` | Только чтение. По устройству: `class` (`router`, `end_device`, `sleepy`, `green_power`), `method` (`leave`, `await_user`), `entry_kind` (`install_code` \| `well_known`), `eligible` + `reason`, `return_path` (`armed` \| `waivable` \| `none`), `user_action` (подсказка из определения или null), `children`, `not_carried` (`groups`, `bindings`, `rules`, `ota`, `scenes`), `warnings`. По заданию: `joining_open` (должно быть false), `capacity` |
| `migration/export` | `job` (UUID от оркестратора), `devices` | Документ переноса (A.2), частями, как документ импорта (`more: true`); отмечает устройства `migrating` (сохраняется). Идемпотентен по `job`. Ошибки: `busy`, `not_found`, `blocked` (идёт OTA или удаление) |
| `migration/release` | `job`, `device`, `method` (`leave` \| `await_user`), `deadline_s` | Точка G2. Блокирует подключение к A на время задания. `leave`: Leave из `devices/remove` с пометкой `moved`, сохраняется и повторяется после перезапуска; `await_user`: ничего не отправляется. Результат `{status: "left" \| "leaving" \| "awaiting_user"}` |
| `migration/finish` | `job`, `device`, `outcome` (`moved` \| `returned` \| `lost`) | `moved`: запись → tombstone (7 дней), событие `device_removed {reason: "moved", to}`. `returned`: отметки сняты. `lost`: tombstone остаётся |
| `migration/abort` | `job` | очередь Leave очищена, отметки сняты, блокировка подключения снята |
| `migration/return` | `device` | нужно, чтобы `entry_kinds` хаба A покрывали вид записи устройства (иначе `unsupported`, если пользователь не отказался от пути возврата): адресное подключение на A для этого IEEE и восстановление из tombstone после подключения |
| `migration/tombstones` | — | `[{device, to, at, expires}]` |
| `migration/status` | `job` | состояния устройств (RFC §5.4) |

### Хаб-цель (B)
<!-- source: #target-hub-b sha256:22035438a537 -->

| Тип | Параметры | Результат |
|---|---|---|
| `migration/prepare` | `job`, `source` `{hub_id, name}`, документ переноса (частями) | Проверяет и готовит. По устройству: `status` (`staged`, `conflict` (уже устройство B), `skip` + `reason`), `definition` (как `network/import/preview`), `uid_changes` |
| `migration/admit` | `job`, `devices` (≤ `max_inflight`), для устройства `install_code` (необязательно), `window_s` (60–3600, продлевается шагами ≤ 254 с), `scan_first` (по умолчанию true), `force` | Точка G1: записывает записи, читает их назад, открывает окно только для перечисленных. Результат `{neighbours_open: [{channel, ext_pan_id, pan_id}], admitting, allow_list, epoch}`. Ошибки: `neighbour_open` (без `force`), `unsupported` (для устройства нет вида записи), `readback_mismatch` |
| `migration/cancel` | `job`, `device` (необязательно) | записи удалены; подготовленные записи удалены, если устройство ещё не подключилось |
| `migration/status` | `job` | состояния устройств и сроки |

События (тема `migration`): `migration_progress {job, device, side,
state, detail}`; `migration_prompt {job, device, text, deadline}` для
действий пользователя; `migration_alert {job, device, kind: "mismatch" |
"entry_already_used"}` (RFC §5.5).

Ошибки (обе стороны): `unauthorized`, `busy`, `not_found`, `conflict`,
`unsupported`, `invalid_value`, `storage_full`, `neighbour_open`,
`readback_mismatch`, `blocked`, `timeout`.

## A.2 Документ переноса `zigbee-rs-hub/device-transfer` v1 (фаза 1)
<!-- source: #a2-transfer-document-zigbee-rs-hubdevice-transfer-v1-phase-1 sha256:131e57e7d7ea -->

Запись устройства — как в документе импорта (`docs/migration.md:240-290`)
плюс блок `hub`; части `network` и `secrets` нет. Неизвестные поля
сохраняются и игнорируются. Идентификаторы ниже — заглушки.

```json
{
  "format": "zigbee-rs-hub/device-transfer", "version": 1,
  "job": "00000000-0000-4000-8000-000000000000",
  "source": {"hub_id": "<32 hex>", "name": "Kitchen hub", "api_version": "1.x"},
  "devices": [{
    "ieee": "<16 hex>", "name": "Hall light",
    "type": "router", "manufacturer": "Example", "model": "Bulb-1",
    "manufacturer_code": 4660, "power_source": 1,
    "node_descriptor": {"logical_type": 1, "mac_capabilities": 142, "manufacturer_code": 4660},
    "endpoints": [{"id": 11, "profile": 260, "device_id": 269, "in": [0, 3, 4, 5, 6, 8, 768], "out": [25]}],
    "attributes": [{"ep": 11, "cluster": 768, "attr": 16394, "value": 31}],
    "hub": {
      "disabled": false,
      "pinned": {"id": "<catalog definition id>", "source": "catalog"},
      "options": {"power_on_behavior": "previous"},
      "entities": [{"uid": "zb:<ieee>:11:light", "name": "Hall", "enabled": true}],
      "reporting": [{"ep": 11, "cluster": 768, "attr": 7, "report": [1, 300, 10]}]
    }
  }]
}
```

Правила полей: `entities[].uid` начинается с id устройства; определение в
`pinned`, которое B не может найти, даёт устройству `skip` с
`reason: "definition"`.

## A.3 Интеграция Home Assistant (фаза 1)
<!-- source: #a3-home-assistant-integration-phase-1 sha256:010319c18e47 -->

| Где | Изменение |
|---|---|
| `hub.py` `_remove_device` / `_remove_entity` (`ha:custom_components/zigbee_rs_hub/hub.py:581-624`) | при `reason: "moved"` убрать объекты сущностей, оставить записи реестров, запомнить ожидаемый перенос |
| `hub.py` `_sync_device` (`:556-578`) | устройство, чья запись принадлежит другому config entry этого домена: перепривязать при совпадении ожидаемого переноса или `migrated_from`, иначе repair issue |
| Создание сущностей (`entity.py:66-72`) | обновить `config_entry_id` записей до добавления сущностей перепривязанного устройства |
| Options flow, сервисы | «Перенести устройства на другой хаб» (план, подтверждение, ход, подсказки); `move_devices`, `return_device` |
| Диагностика | состояние задания и устройств |

## A.4 Отложено (RFC §6)
<!-- source: #a4-deferred-rfc-6 sha256:c463477cc114 -->

Набросано в первой редакции (история этого файла,
[#251](https://github.com/faronov/zigbee-rs-hub/pull/251)), не входит в
фазу 1:

- `migration/grant`, `migration/grant/request`, `migration/grant/revoke` и
  `auth` по гранту с challenge-response; `identity_key` в `hub/info`;
  служба DNS-SD `_zigbee-rs-hub._tcp` (RFC §6.2).
- `migration/export.seal` и объект `secrets` в документе переноса
  (`x25519-hkdf-aes128gcm`) для ключей install code и GPD (RFC §6.3).
- Поля блока `hub` `groups`, `bindings`, `ota`, `gp`, `install_code_known`;
  верхнеуровневые `definitions` и `rules`; `migration/prepare.options` для
  конфликтов групп (RFC §6.1, §6.4).
- Значения `method` `touchlink_reset`, `commissioning_cluster`, `gp_sink`
  (RFC §6.4, §6.6, §6.7).
