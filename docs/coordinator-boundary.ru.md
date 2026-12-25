[English](coordinator-boundary.md) | **Русский**
<!-- source: coordinator-boundary.md sha256:e3b0c44298fc -->

> **Сокращённый перевод; полный текст — в английской версии.** Здесь
> сохранены все разделы, ключевые решения, типы, таблицы и команды;
> подробные заметки «As implemented», размеры и списки тестов пересказаны
> кратко.

# Граница бэкенда координатора (фаза плана 4)
<!-- source: #coordinator-backend-boundary-plan-phase-4 sha256:b8ddf8895a81 -->

**Состояние:** PR A–G, I, H1 (выбор бэкенда, §6) и H2 (прошивка Dongle-M
на бэкенде EZSP, [dongle-max.md](dongle-max.ru.md)) реализованы; J открыт.
Документ реализует шаг 2 из [coordinator-profiles.md](coordinator-profiles.ru.md)
§5. Проектный текст — план, сделанный на `main` 1feaac8; заметки «As
implemented» фиксируют, где код отличается. С тех пор существуют все три
бэкенда: ZRHP (`hub_ncp::coord`), EZSP (`hub_ezsp::coord`,
[ezsp-backend.md](ezsp-backend.ru.md)) и ZNP (`hub_znp::coord`,
[znp-backend.md](znp-backend.ru.md)). Обновление прошивки радио EZSP и ZNP
выполняет прошивка шлюза вне этой границы (§5).

Содержание: [1. Связи](#1-текущие-связи) ·
[2. Предлагаемая граница](#2-предлагаемая-граница)
([2.8 Код LUMI](#28-код-производителя-координатора-при-подключении-устройств-lumi)) ·
[3. Модель потоков](#3-модель-потоков) ·
[4. Отображение ZRHP](#4-отображение-zrhp-hub_ncpcoord) ·
[5. EZSP и ZNP](#5-отображение-ezsp-и-znp-проверка-абстракции) ·
[6. Функции Cargo и размер](#6-функции-cargo-и-размер) ·
[7. План миграции](#7-план-миграции-небольшие-pr-по-порядку) ·
[8. Риски и решения](#8-риски-и-нужные-решения)

Инварианты каждого шага: ID сообщений ZRHP, полезные нагрузки,
`CallOpts`/тайм-ауты, порядок запросов и байты `hubdata` не меняются;
возобновление, нижние границы `NWK_INIT` и повторная выдача не
затрагиваются; каждый PR компилируется, проходит CI и сохраняет поведение,
если не перечисляет видимое пользователю изменение.

## 1. Текущие связи
<!-- source: #1-current-coupling-inventory sha256:3afc549345c2 -->

Исходная таблица (в английской версии — с номерами строк) перечисляла
места, где hub-app, hub-devices, hub-ncp, hub-core и прошивка зависели от
ZRHP напрямую. По категориям:

| Категория | Что было | Что нужно от бэкенда |
|---|---|---|
| транспорт | `Client::start(APS_DATA_REQUEST)` с блокирующим сопоставлением TID; управляющие вызовы GP, групп, удаления и разрешения подключения **блокировали поток приложения** | неблокирующая отправка, тикеты, один терминальный исход на запрос |
| потоки | подписчик ZRHP → **неограниченный** вход приложения | приёмник событий |
| хранилище | `with_store` KV в реестре, последних состояниях, автоматизациях, каталоге, OTA; ключ `cfg/tx_power` бэкенда в пространстве приложения | `KvStore`, ключи бэкенда отдельно |
| жизненный цикл | `peer_cookie` как эпоха, регистрация конечных точек и перечень устройств на потоке приложения | эпоха сессии, конечные точки как конфигурация, запрос перечня |
| ошибки | `Status` ZRHP → коды API; `Status(u8)` как «ZRHP status» | нормализованный `CoordError` |
| администрирование, диагностика, бэкап | сканирование, канал, мощность, бэкап/восстановление, счётчики, OCB ⇄ записи ZRHP | блокирующий API администрирования на рабочих потоках, нейтральная диагностика |
| сборка | безусловный `zigbee-zrhp` в hub-core | функция Cargo |

## 2. Предлагаемая граница
<!-- source: #2-proposed-boundary sha256:5ac0c3c27b25 -->

### 2.1 Крейты
<!-- source: #21-crates sha256:7147c9d0028f -->

```text
hub-store   Flash, Journal, Store (moved unchanged), crc32c (one-shot + streaming), KvStore    no zigbee-zrhp
hub-coord   boundary types + traits; ApsRequest/ApsIndication/GP types moved
            from hub-devices (re-exported at old paths); `testkit` feature
hub-devices → hub-coord
hub-ncp     → hub-store, hub-coord, zigbee-zrhp; new `coord` module = the ZRHP adapter
hub-app     → hub-store, hub-coord, hub-devices; feature `zrhp` → hub-ncp
hub-core    `zigbee-zrhp` behind feature `zrhp`
firmware    features zrhp | ezsp | znp, exactly one
```

Адаптер ZRHP живёт в hub-ncp: знание ZRHP остаётся в одном крейте.

### 2.2 Запросы, исходы, события
<!-- source: #22-requests-outcomes-events sha256:0c2ee9be3465 -->

```rust
pub struct RequestId(pub u32);              // allocated by the adapter, no rendezvous
pub enum Request {
    Aps(ApsRequest), Gp(GpRequest),
    Group { endpoint: u8, group: u16, add: bool },
    RemoveDevice { ieee: u64, nwk: Option<u16> },
    PermitJoin { duration_s: u8, target: Option<u16> },
    DeviceInventory,
}
pub enum Progress { Accepted { zcl_tsn: Option<u8> } }   // optional, at most once
pub enum Terminal {                       // exactly one per RequestId
    Delivered, Sent, NotDelivered(CoordError), Refused(CoordError),
    Unknown(CoordError), Cancelled, Done(Reply),
}
pub trait Coordinator: Send {
    fn submit(&mut self, req: Request, deadline: Option<Duration>) -> Result<RequestId, CoordError>;
    fn cancel(&mut self, id: RequestId);
    fn status(&self) -> CoordStatus;
}
```

События `CoordEvent`: сессия (`Up{epoch, info, caps}` / `Down` /
`Incompatible`), владение, состояние сети, окно подключения, индикации,
`DeviceJoined`, `DeviceAuthorized`, `JoinDenied`, `DeviceLeft`, GP,
`RouteRecord`, `Progress`/`Done` запросов, `ScanProgress`, `Dropped`.

**Контракт** (проверяется `hub-coord::testkit`, §2.9):
- терминальный исход никогда не опережает индикацию, которую NCP отправил
  раньше; `Progress` идёт до `Terminal`;
- у каждого запроса ровно один терминальный исход, в том числе при потере
  сессии: EZSP и ZNP завершают запросы в полёте как
  `Unknown(DeliveryUnknown)` при `Down`; ZRHP держит их (бесшовное
  возобновление) и сообщает настоящий исход после `Up`;
- управляющие запросы — **барьеры**: ничто отправленное позже не доходит
  до NCP раньше их завершения.

Движок (PR F): `ZigbeeTransport::submit` возвращает `RequestId`,
`Hub::on_outcome` принимает исходы; с PR G hub-app передаёт запросы в
`Coordinator`. Конечные точки — конфигурация бэкенда при создании
(`BackendConfig { endpoints }`): EZSP принимает `addEndpoint` только до
`networkInit`, ZNP нужен `AF_REGISTER` после каждого сброса, ZRHP
повторяет их при каждом возобновлении. Сосуществование — потокобезопасный
`RadioControl::set_coex`, вызываемый из колбэков Wi-Fi.

### 2.3 Ошибки
<!-- source: #23-errors sha256:e11daa2d5e82 -->

```rust
pub enum CoordError {
    Unsupported, Busy, LinkDown, NoAck(Code), Timeout, DeliveryUnknown,
    Backend { code: Code, kind: Kind },
    Other(Cow<'static, str>),
    Described(Box<Described>),
}
```

Коды API остаются **по контексту** и закреплены golden-файлами JSON:
движок — `busy` для отказов и `not_delivered` для сбоев доставки;
администрирование — прежняя таблица, включая `failed`. Тексты ошибок ZRHP
сохраняются байт в байт; вызывающие классифицируют ошибки через
`CoordError::meaning()`.

### 2.4 Возможности
<!-- source: #24-capabilities sha256:8b7be4cc2231 -->

Одно значение `Capabilities` на сессию (у ZRHP может меняться после
перезапуска NCP): бэкенд, модель владения, `max_in_flight`, `max_asdu`,
фрагментация, членство в группах, размеры таблиц, GP (sink, proxy),
сосуществование, операции радио, бэкап (экспорт, ключи, восстановление),
`fw_update` (`ZrhpAb` | `GeckoXmodem` | `TiRomBsl`), диагностика,
`manufacturer_code` (`Request::ManufacturerCode`, §2.8).

### 2.5 Идентичность сети и владение
<!-- source: #25-network-identity-and-ownership sha256:ff742ca2b46d -->

`OwnershipModel { HostStore /* ZRHP */, NcpNv /* EZSP, ZNP */ }`;
`NetworkIdentity` — EPID, `key_id` (SHA-256 с доменной меткой от ключа,
8 байт, если известен), справочно PAN ID, канал, номер ключа, IEEE
координатора. **Сопоставление:** EPID должен совпасть, `key_id` — тоже,
если известен обеим сторонам, иначе решает только EPID; PAN ID, канал и
номер ключа справочные. **Полномочия:** при `HostStore` решает бэкенд
(жизненный цикл ZRHP); при `NcpNv` hub-app сравнивает идентичность NCP с
меткой в `hubdata` (§2.7). `coordinator-profiles.md` §3 должен убрать канал
и PAN ID из списка идентичности (сделано).

### 2.6 Администрирование (только рабочие потоки; по умолчанию `Err(Unsupported)`)
<!-- source: #26-administration-job-threads-only-defaults-errunsupported sha256:a3b96104e078 -->

Трейт `NetworkAdmin`: `form`, `leave_reset`, `energy_scan`, `active_scan`,
`change_channel`, `set_tx_power`, `tx_power_setting`,
`coordinator_tables`, `zdo_request`, `diagnostics`, `backup_export`,
`restore_encoder`, `restore_check`, `backup_restore`, `firmware`,
`watchdog`.

Watchdog здоровья NCP (`hub_coord::watchdog`, device-support 14.6) — одна
машина решений, которую каждый бэкенд запускает раз в секунду в своём
потоке; он просит keepalive или сброс, бэкенд сбрасывает через свою линию
или мягким сбросом; его память сохраняется между перезапусками хаба
(`zrhp/watchdog`, `ezsp/watchdog`, `znp/watchdog`). JSON OCB остаётся в
`ocb.rs` hub-app; `RestoreOptions::ieee_write_once` — согласие оператора на
одноразовую запись IEEE (EZSP).

### 2.7 Хранилище хаба и метка hubdata
<!-- source: #27-hub-owned-storage-and-hubdata-tagging sha256:0391351bed75 -->

Трейты `Kv` / `KvStore` (одна блокировка на вызов, без копирования); один
журнал остаётся общим, поэтому хранение не меняется.

**Метка** — ключ KV `hub/owner`:
`{"v":1,"backend":"zrhp","epid":…,"key_id":…|null,"pan_id":…,"channel":…,"key_seq":…,"coordinator":…}`.

| Класс | Ключи |
|---|---|
| сетевые | `dev/`, `st/`, `grp/`, `bnd/`, `gpb/` (привязки GP и `gpb/config` — настройки GP; `bnd/gp` — последний номер привязки, без него они недействительны), `auto/`, `ota/d/`, `bkp/last`, `removed` |
| хаба | `udef/`, `usrc/`, `cfg/tz`, `cfg/tz_name`, `cfg/ntp`, `cfg/catalog`, `cfg/report`, `ota/cfg`, `bkp/replaced/<ext_pan_id>` и их порядок `bkp/replaced` |
| бэкенда | `cfg/tx_power` (на месте); новые — под `zrhp/`, `ezsp/`, `znp/` |

**Защита от чужих записей** — в слое KV: сетевые ключи становятся только
для чтения (простое «не загружать» позволило бы следующей очистке реестра
удалить все `dev/`). Метка другого бэкенда — записи не загружаются и не
пишутся (`foreign`); `NcpNv` — реестр загружается только для чтения
(`unverified`), трафик устройств отвергается до совпадения идентичности.
Действия оператора `network/registry/adopt` и `network/registry/clear`
(оба с `confirm`) переписывают метку или удаляют сетевые ключи;
`network/reset`, `network/restore` и `network/adopt` тоже переписывают
метку. Миграция при первой загрузке прошивки с меткой выводит её из
`NetworkRecord` ZRHP; старые прошивки ZRHP метку игнорируют (откат на них
безопасен), метку EZSP они не соблюдают (задокументированное
ограничение).

**Как реализовано (PR I):** `kv::scope`, `Gate` (`Open`, `ReadOnly`,
`Closed`), `Guarded`, `OwnerTag`, `RegistryState::check` (`Untagged`,
`Owned`, `Unverified`, `Foreign`); миграция — в `Hub::start` до
возобновления и загрузки реестра; изменения правил и OTA отвергаются как
`registry_read_only`, пока шлюз не открыт; `network/info.registry`
показывает состояние. Рост образа — около +4,7 КБ.

### 2.8 Код производителя координатора при подключении устройств LUMI
<!-- source: #28-coordinator-manufacturer-code-while-lumi-devices-join sha256:0876b0877394 -->

Некоторые устройства Xiaomi/Aqara (LUMI) при подключении читают node
descriptor координатора (`Node_Desc_req` к 0x0000) и ждут код
производителя LUMI `0x115F`; с другим кодом они выходят из сети или
остаются, но не шлют отчёты. В issue zigbee2mqtt это описано для датчика
двери Aqara E1 `lumi.magnet.acn001` (MCCGQ14LM; подтверждено захватом:
работает, когда координатор отвечает `0x115F`), пульта E1
`lumi.remote.acn004` (WXKG17LM), выключателя H1 `lumi.switch.n2aeu1`
(WS-EUK04), выключателя D1 QBKG26LM, датчика T1 WSDCGQ12LM и розетки
`lumi.plug.maeu01` (последние четыре — со слов пользователей). Старые
`lumi.sensor_*` (OUI Jennic `00:15:8D`) отпадают по другой причине
(старение детей у родителя).

**Как делают другие** (только поведение): адаптер ember в
zigbee-herdsman ставит `0x115F` (`setManufacturerCode` EZSP) при
подключении через trust center устройства с префиксом IEEE `54:EF:44`
или `04:CF:8C` и возвращает свой код (`0x1049`, Silicon Labs), когда
подключение закрывается или подключается устройство с другим префиксом;
адаптер ZBOSS — так же через `ZDO_SET_NODE_DESC_MANUF_CODE`. bellows
(ZHA) ставит `0x115F` и возвращает `0x1049` через 180 с. Прошивка
координатора Z-Stack от Koenkk сама отвечает таким устройствам `0x115F`
(в штатном Z-Stack дескриптор вкомпилирован в `ZDConfig.c`: ни команда
MT, ни элемент NV его не меняют). Наблюдали, что ConBee отвечает датчику
E1 `0x115F`.

**Правила** (`hub_app::mfrcode`): префикс IEEE (OUI, более длинный
префикс или целый адрес, 3–8 байт в виде `54:ef:44`) и код, который
получает подключающееся устройство с ним, `enabled` и источник. Триггер —
адрес IEEE, потому что `Node_Desc_req` приходит раньше, чем хаб узнаёт
модель. Источники сливаются по префиксу, более поздний заменяет правило
более раннего:
1. **Встроенные**: `WORKAROUND_JOIN_MANUF_IEEE_PREFIX_TO_CODE` из
   zigbee-herdsman (`src/adapter/const.ts`): `54:EF:44` (OUI LUMI United
   Technology) и `04:CF:8C` (OUI Xiaomi, его используют устройства Aqara)
   → `0x115F`; плюс новый OUI LUMI `18:C2:3C` → `0x115F` на всякий случай
   (herdsman упоминает его в комментарии; сообщений пока нет). Не
   `00:15:8D` (OUI Jennic).
2. **Каталог**: запись `hub/join-workarounds` установленного каталога
   (исходник `definitions/hub/join-workarounds.yaml` — для рукописных
   описаний `faronov/zigbee-rs-definitions`, когда их zdefc узнает
   ключ), чей `x-join-workarounds`
   (необязательное расширение, ключ 66) перечисляет `{match, code}`, не
   больше 32. Обновление каталога добавляет производителя без обновления
   прошивки; старые хабы ключ пропускают. Хаб находит запись по её
   условию совпадения в банке каталога (`zigbee-rs-hub` /
   `join-workarounds`, один поиск по индексу) раз в минуту: на хабах с
   полным каталогом (функция `catalog-full`); у хабов, загружающих
   описания только по запросу (S3 на 4 МБ, lite), — встроенные и
   пользовательские правила.
3. **Пользовательские**: не больше 16, в хранилище хаба (`cfg/mfr_code`,
   уровня хаба, компактная двоичная запись); добавляются, меняются, отключаются и удаляются через API
   или Настройки › Join workarounds. Правило пользователя с префиксом
   встроенного или каталожного заменяет его (`enabled: false` отключает).

Устройство берёт правило самого длинного совпавшего префикса (целый
адрес важнее OUI); отключённое правило кода не даёт. Если правил нет,
известное хабу устройство (переподключение, новый опрос) берёт код из
своего определения: `x-join-mfr-code` (необязательное расширение,
ключ 65, верхнего слоя; `Resolution::join_mfr_code`, источник
`definition`).

**Поведение** (как адаптер ember в zigbee-herdsman, плюс удержание на
время опроса):
- Пока подключение открыто (и 10 с после закрытия), каждое допущенное
  подключение (`DeviceJoined`, в том числе через роутер: обработчик
  подключений Trust Center в EZSP, `EVT_DEVICE_JOINED` в ZRHP) ставит код
  подключившегося или обычный код бэкенда, если правила нет (возврат,
  который herdsman делает при подключении другого производителя).
  `Device_annce` в это время только добавляет или продлевает удержание
  устройства с правилом: любое устройство анонсирует себя снова, и
  анонс другого производителя не должен отнять код у подключающегося
  устройства LUMI.
- Код, понадобившийся, пока запрос другого кода в пути, отправляется
  сразу по итогу этого запроса.
- Когда подключение закрывается, возвращается обычный код, кроме случая,
  когда устройство, взявшее код, ещё опрашивается: каждое такое
  устройство удерживает свой код (по удержанию на устройство, так что
  одновременные подключения учитываются) до 30 с после завершения опроса
  (`interview_progress` `done`; известное устройство, которое
  переподключилось и не опрашивается заново: его завершённый опрос
  замечается через 10 с), не дольше 5 мин после подключения или до
  удаления либо повторного подключения без правила. При нескольких
  удержаниях действует код последнего подключения.
- Переподключение при закрытом подключении добавляет удержание, если у
  устройства есть правило, иначе ничего не меняет.
- `fixed` (код, например `0x115F`): всегда этот код; `enabled: false`
  (по умолчанию `true`): всегда обычный код, без удержаний.
- Обычный код: ZRHP `0x0000` (что NCP zigbee-rs отвечал всегда), EZSP
  `0x1049` (что ставят zigbee-herdsman и bellows при старте).
- NCP хранит код в RAM. Хаб задаёт нужный код в каждой новой сессии NCP
  (изменился `CoordStatus::epoch`): после сброса NCP и после перезапуска
  хаба, который поэтому возвращает обычный код, даже если NCP сохранил
  другой (возобновление ZRHP). Отказ, кроме «не поддерживается»,
  повторяется через 5 с; «не поддерживается» останавливает попытки до
  конца сессии.
- `Request::ManufacturerCode { code }` (управляющий запрос через
  `CoordTransport::submit_own`, в том числе пока записи проверяются: это
  не трафик устройств); `Capabilities::manufacturer_code`.
- Размер: не больше 51 правила по 16 Б (3 встроенных, 32 из каталога,
  16 пользовательских) и по удержанию на подключающееся устройство;
  запись настроек — не больше 198 байт; карточка веб-интерфейса — модуль,
  загружаемый при открытии Настроек (0,7 KB в сжатом виде). Flash в
  lite-образе EZSP (`zrh-gw03`): около 13,3 KB (10,7 KB — правила, код
  подключений и состояние, 2,9 KB — настройки); в том же изменении это
  оплачено записью float без форматтера core (`zdef::num::F64`, на
  12,7 KB меньше: `docs/coordinator-profiles.md`): образ больше main на
  0,6 KB и сохраняет запас 128 KiB в CI (`docs/zb-gw03.md`).

**Бэкенды:**

| Бэкенд | Как | Поддержка |
|---|---|---|
| ZRHP | `NWK_SET_MANUFACTURER_CODE` (0x010C, `u16 code`): NCP zigbee-rs меняет свой node descriptor ZDO (faronov/zigbee-rs#106). Не сохраняется, хаб задаёт снова | да; старый NCP отвечает `UNSUPPORTED_COMMAND`: `supported: false` |
| EZSP | `setManufacturerCode` (кадр 0x0015, `uint16_t code`) в EZSP 8–18: без параметров ответа до 13, `sl_status_t` с 14; им EmberZNet отвечает на `Node_Desc_req`. Теряется при сбросе NCP | да |
| ZNP | в Z-Stack 3.x нет установки во время работы (MT_SYS/MT_APP_CNF/MT_ZDO, элементы NV). Прошивка Koenkk сама отвечает устройствам LUMI `0x115F` | нет: отказ сразу, `supported: false` |

**API** (запросы обслуживания; оба отвечают состоянием):
- `network/manufacturer_code` — состояние.
- `network/manufacturer_code/set` {`enabled`, `fixed` (код или null),
  `rules` (пользовательские правила целиком: [{`match`, `code` (число или
  `"0x115F"`), `enabled` (по умолчанию true)}], по одному на префикс
  (`54:EF:44` и `54ef44` — один: побеждает последнее, на месте первого),
  не больше 16, иначе `no_space`)} — каждое поле, если задано. Встроенное или каталожное
  правило меняется или отключается пользовательским с тем же префиксом;
  удаление этого пользовательского правила возвращает исходное.

Состояние: {`enabled`, `fixed`, `supported` (null, пока NCP не
спрашивали), `code` (чем NCP отвечает сейчас; null, пока хаб не задал
его в этой сессии), `desired`, `normal`, `active` {`reason` (`join`,
`join_unmatched`, `interview`, `fixed`, `disabled`, `default`), `device`,
`rule` {`match`, `code`, `enabled`, `source` (`builtin`, `catalog`,
`user`, `definition`)}}, `held_by` [{`device`, `code`, `source`,
`interviewed`, `remaining_s`}], `rules` (действующие правила с
источниками), `switches`, `last_error`};
то же в `hub/system` `app.manufacturer_code`. `hub/info` `maintenance`
содержит `manufacturer_code`, если бэкенд умеет его задавать (тогда
веб-интерфейс показывает карточку). В журнал пишется, какое правило взяло
устройство и каким кодом отвечает NCP.

### 2.9 Набор контрактных тестов (`hub_coord::testkit`)
<!-- source: #29-contract-suite-hub_coordtestkit sha256:a1faa3a52b7f -->

Каждый бэкенд прогоняет один общий набор на своём симуляторе NCP:
функция `testkit` крейта `hub-coord` (только для тестов, dev-зависимость
бэкенда). Бэкенд реализует `testkit::Harness` поверх симулятора и
вызывает `hub_coord::contract_suite!(MyHarness)` в тестовом модуле:
каждый сценарий становится `#[test]`, а каждый журнал проверяется
`testkit::log::check` (один терминальный исход на запрос, прогресс до
него, `Up` и `Down` чередуются). Запуск: `cargo test -p <crate>
conformance`.

| Сценарий | Что требуется от бэкенда |
|---|---|
| сессия сообщает эпоху, состояние и возможности | `Up` с эпохой; снимок совпадает; `backend`/`ownership` как объявлено; `max_asdu` соблюдается |
| исходы APS следуют NCP | `Delivered`, `Sent` (без ACK, группа, широковещание), занятость, `Unknown(Timeout)` по сроку (позднее подтверждение ничего больше не завершает), `NotDelivered` |
| исход не опережает индикацию | индикация, которую NCP отправил раньше, сообщается раньше; отмена запроса, уже взятого NCP, ничего не меняет |
| порядок по устройству | на NCP одна одноадресная передача на устройство, исходы в порядке отправки |
| барьеры и отмена | управляющий запрос — барьер; запрос из очереди, отменённый до отправки, завершается `Cancelled` и не отправляется |
| предел очереди | сверх предела `submit` сразу отказывает с `Busy` |
| перезапуск NCP | `Down`, новая эпоха в `Up`; запрос на NCP завершается `Unknown(DeliveryUnknown)` между ними, запрос из очереди уходит после `Up` |
| шлюз трафика | `NcpNv`: трафик устройств только для сессии, сеть которой приложение подтвердило; позднее решение о прежней эпохе ничего не открывает. Без шлюза (`HostStore`): запрос, отправленный сразу, доставляется |
| чужая сеть | удерживается до подъёма или поднимается с закрытым трафиком |
| спящий потомок | симулятор NCP держит в косвенной очереди кадр потомка, и только его: одноадресный кадр маршрутизатору тем временем `Delivered`; опрос потомка в симуляторе выпускает кадр (`Delivered`); опрос сообщается (EZSP `pollHandler`, ZRHP `EVT_CHILD_POLL`) или проверяется его отсутствие (ZNP); срок ограничивает ожидание |
| полная очередь событий | события задерживаются по порядку, ни одно не теряется |

Законные различия не пропускаются: тестовая обвязка объявляет их в своём
`testkit::Profile`, и сценарий проверяет объявленное поведение. Сценарий
может пройти для профиля более короткий путь, но только проверив то, что
профиль объявляет (например,
`device_traffic_waits_for_the_applications_decision` проверяет, что бэкенд
без шлюза трафика сразу доставляет запрос, и на этом заканчивается).

| Поле `Profile` | ZRHP | EZSP | ZNP |
|---|---|---|---|
| `ownership` | `HostStore` | `NcpNv` | `NcpNv` |
| `busy` (NCP занят) | `Retried` (доставлено) | `Reported` (`Refused(Busy)`) | `Reported` |
| `child_polls` | `Reported` | `Reported` | `NotReported` (в MT нет индикации опроса; проверяется отсутствие) |
| `traffic_gate` | нет | да | да |
| `held_network` | `HostStore` | `GateBeforeInit` (без `networkInit`) | `UpTrafficGated` |
| `oversize` | `ByNcp` | `AtSubmit` | `AtSubmit` |

**Новый бэкенд** должен пройти весь набор до подключения к hub-app:
1. добавить `hub-coord = { workspace = true, features = ["testkit"] }` в
   его `[dev-dependencies]`;
2. реализовать `Harness` поверх симулятора: `start(Setup)` (своя или
   чужая сеть, спящий потомок, шлюз трафика) и крючки неисправностей
   (задержать и выпустить подтверждения, занятость, недоступность,
   индикация, зависший управляющий запрос, перезапуск NCP, опрос
   потомка);
3. объявить свой `Profile`; различие, которому не подходит ни один
   вариант, получает новый вариант, описанный здесь, и сценарий его
   проверяет — никогда не `return`, который ничего не проверил;
4. `hub_coord::contract_suite!(Harness)`.

Рабочие потоки EZSP и ZNP используют общий учёт запросов
`hub_coord::worker` (квитанции, предел очереди, отмена, буфер событий,
шлюз трафика); новому бэкенду с рабочим потоком следует использовать его,
а не копировать.

## 3. Модель потоков
<!-- source: #3-threading-model sha256:1b5beaa33ec4 -->

**Было:** поток приложения блокировался до 10 с на управляющих вызовах и
ждал сопоставления TID для каждой APS-отправки; входной канал и
рассылка подписчикам не были ограничены.

**Предложено:**

```text
API/WS/MQTT ─► Input (unchanged) ─► app thread ─ submit() ─► adapter command path
backend worker ─► bounded event queue (64 slots, boxed variants)
               └─► doorbell Input::Coord (AtomicBool; at most one outstanding)
admin job threads ─► NetworkAdmin (blocking allowed)
```

1. Поток приложения никогда не ждёт ввода-вывода или worker.
2. По `Input::Coord` приложение забирает до 64 событий и звонит себе
   снова, если остались.
3. Worker может блокироваться (последовательный порт, полная очередь
   событий) — цикла взаимоблокировки нет.
4. Полная очередь останавливает чтение канала; обратное давление доходит
   до NCP через кредиты ZRHP или управление потоком UART.
5. Предел очереди команд — 2048 запросов (дальше `Busy`).
6. Ёмкость «в полёте» каждый бэкенд соблюдает сам: насос ZRHP держит
   запросы сверх `max_aps_inflight` и по одному запросу на устройство за
   раз; EZSP и ZNP держат излишек в FIFO worker.

## 4. Отображение ZRHP (`hub_ncp::coord`)
<!-- source: #4-zrhp-mapping-hub_ncpcoord sha256:4c58dade19d8 -->

- **Насос в потоке `hub-lifecycle`** заменяет прежний форвардер: команды
  приложения и события NCP идут через одну очередь; управляющие запросы —
  тикеты, которые насос опрашивает, а не вызовы, в которых он ждёт; пока
  управляющий запрос не завершён, более поздние сообщения ждут (тот же
  барьер, что раньше). Исходы APS выдаются на месте их
  `EVT_APS_DATA_CONFIRM` в потоке событий. Инварианты закреплены тестами
  `coord::pump` (возобновление во время управляющего запроса, порядок
  событий через полную очередь, хранилище раньше приложения и др.).
  Слияние с потоком жизненного цикла сэкономило стек (7 КиБ на
  `zrh-lite`).
- Проверки готовности, сессия (`Down` при выходе из `Ready`, `Up` после
  возвращения и регистрации конечных точек), эпоха (`peer_cookie`) — как
  раньше.
- **Терминальные исходы и счётчики:**

  | Ветвь | Терминальный исход | Счётчики |
  |---|---|---|
  | подтверждение 0, флаг bit0 (пришёл APS ACK) | `Delivered` | accepted, delivered |
  | подтверждение 0 без него | `Sent` | accepted |
  | подтверждение ≠ 0 | `NotDelivered` (с `zb_status`) | accepted, not_delivered |
  | Success без тела подтверждения | `Sent` | accepted |
  | NCP Busy | `Refused(Busy)` | busy |
  | другой статус NCP | `Refused(Backend)` | failed |
  | тайм-аут драйвера | `Unknown(Timeout)` | accepted, unconfirmed |
  | сброс, отказ, кодек, закрытие, локальный `TooLarge` | `Unknown` | failed |

- Возможности — из `Negotiated` (ёмкости и биты возможностей NCP),
  `HostStore`, `ZrhpAb`.
- **Доказательство неизменности обмена и хранения:** кодировщики
  перенесены, а не переписаны; те же вызовы с теми же `CallOpts`; барьеры
  воспроизводят прежнюю сериализацию; golden-трасса симулятора,
  golden-образ журнала, golden JSON API и байты OCB/восстановления.

**Реализовано в PR G:** `ZrhpCoordinator`, `hub_coord::EventQueue`
(64 слота), звонок `Input::Coord`, предел 2048, отмена, конечные точки
перед `SessionEvent::Up`, перечень устройств как собственный запрос
приложения, запоминание удалённых устройств (`removed`, до 64),
удаление не трогает радио, если устройство уже подключилось снова под
другим адресом,
`NetChange`, `network/info` из `CoordStatus`, автоматизации, ждущие
открытых управляющих запросов. Рост образа — около +15 КБ (позже 5,4 КБ
возвращено).

## 5. Отображение EZSP и ZNP (проверка абстракции)
<!-- source: #5-ezsp-and-znp-mapping-validates-the-abstraction sha256:40b20f05b608 -->

Столбец ZNP реализован в `hub_znp::coord` для Z-Stack 3.x.0 (проверен на
стике CC2652P со сборкой 20250321). Столбец EZSP был закреплён для EZSP 13
(EmberZNet 7.4.x, NCP SONOFF Dongle Max) и проверен для 14–18 по
заголовкам SDK; EZSP 8–12 добавлены позже со своими кадрами ключей. На
Dongle Max запускались начало сессии, ёмкости, разрешение подключения,
подключение и опрос спящего устройства, экспорт бэкапа и восстановление в
ту же сеть; остальное проверено на хосте.

| Граница | EZSP/ASH (EmberZNet) | ZNP/MT (Z-Stack) |
|---|---|---|
| APS submit / `Accepted` | `sendUnicast`/`sendMulticast`/`sendBroadcast`, `messageTag` (u8 в 13, u16 с 14) ↔ RequestId; ответ на отправку — `Accepted` | `AF_DATA_REQUEST(_EXT)`, `TransID` ↔ RequestId; SRSP |
| Терминальный исход | `messageSentHandler`: успех = `Delivered` только для unicast с APS `RETRY`, иначе `Sent`; `DELIVERY_FAILED` → `NotDelivered(NoAck)` | `AF_DATA_CONFIRM`; нет, если SRSP неудачен |
| Занятость / в полёте | `MAX_MESSAGE_LIMIT_REACHED`, `NO_BUFFERS`, `NETWORK_BUSY` → `Refused(Busy)`; `APS_UNICAST_MESSAGE_COUNT` (32) = `max_in_flight` | ёмкость не сообщается: 16 unicast ждут подтверждения; `MEM_ERROR`, `BUFFER_FULL`, `MAC_NO_RESOURCES` → `Refused(Busy)` |
| Макс. ASDU | `maximumPayloadLength` после NETWORK_UP | 82 байта, без фрагментации |
| Индикации, подключения | `incomingMessageHandler`, `trustCenterJoinHandler` → `DeviceJoined` / `JoinDenied` / `DeviceLeft { rejoin: None }` | `AF_INCOMING_MSG(_EXT)`, сырой ZDO через `ZDO_MSG_CB_REGISTER(0xFFFF)`, `ZDO_TC_DEV_IND` → `DeviceJoined`, `ZDO_LEAVE_IND` → `DeviceLeft { rejoin: Some(_) }` |
| Эпоха сессии | каждая сессия начинается сбросом ASH; самопроизвольный RSTACK или ERROR её завершает | `SYS_RESET_IND`, `ZDO_STATE_CHANGE_IND` |
| Конечные точки | `addEndpoint` до `networkInit` в каждой сессии | `AF_REGISTER` после каждого сброса при поднятой сети |
| Группы | `setMulticastTableEntry`, таблица пишется заново в каждой сессии | `ZDO_EXT_ADD_GROUP` (в NV) |
| Владение | `NcpNv`; идентичность = `getNetworkParameters` + `getNetworkKeyInfo` + `exportKey` (ID ключа; `None`, если ключ не экспортируется) | `NcpNv` (`ZCD_NV_*`) |
| Бэкап | `exportKey`, `exportLinkKeyByIndex`, счётчики, таблица детей; восстановление через токены EUI64, `setValue` счётчиков, `setInitialSecurityState`, `importLinkKey`, `formNetwork`, `setChildData`, сбросы NCP ([ezsp-backend.md](ezsp-backend.ru.md)) | чтение NV (NIB, ключи, `TCLK_SEED`, таблицы ключей, менеджер адресов); восстановление как `write_network_info` из zigpy-znp |
| Обновление прошивки | вне границы: прошивка шлюза переводит EFR32 в загрузчик Gecko линиями платы и передаёт GBL по XMODEM-CRC (`hub_core::gecko`; `launchStandaloneBootloader` не используется); бэкенд сообщает `fw_update: None` | вне границы: прошивка шлюза управляет ROM BSL TI через линии сброса и backdoor (`hub_core::tibsl`, платы lite-редакции); бэкенд сообщает `fw_update: None` |

**Выводы:** оба протокола — последовательные «команда/ответ» с
асинхронными колбэками, поэтому один worker на бэкенд подходит к модели
тикетов; при владении в NV решает метка хаба; на EZSP и ZNP удалённая
настройка GP — это ZCL, собираемый хостом; порядок барьеров — часть
контракта для всех бэкендов.

## 6. Функции Cargo и размер
<!-- source: #6-cargo-features-and-size sha256:4b76b8f52ef6 -->

```toml
# hub-app
hub-ncp = { workspace = true, optional = true }   # zigbee-zrhp dependency removed
[features]
default = ["zrhp"]        # plus "ota-store" (implies "ota") from #55
zrhp = ["dep:hub-ncp"]
```

План: `App::start_backend(...)`, обёртка `App::start_with` под `zrhp`,
`compile_error!` в прошивке без ровно одного бэкенда, проверки CI
(`cargo test -p hub-app --no-default-features --features zrhp`,
`cargo build -p hub-app --no-default-features`, `cargo tree -e normal` без
`hub-ncp`/`zigbee-zrhp`); оценка +2–6 КБ флеш-памяти для образа ZRHP,
образы EZSP/ZNP теряют около 109 КБ hub-ncp и zigbee-zrhp.

**Как реализовано (PR H1):**
- функции hub-app `zrhp` (по умолчанию), `ezsp`, `znp`; могут быть
  включены вместе (у hubctl — все три); без функций собирается приложение
  без бэкенда;
- `Backend { coordinator, kv, radio }`: `coordinator` — замыкание, которое
  приложение вызывает со своей очередью событий; `kv` — `Arc<dyn Records>`
  (хранилище, чьи сетевые записи, отчёты о владении, разрешён ли трафик,
  замена сети, мощность передатчика, `hub/system`); `Backend::zrhp(hub)` и
  `Backend::ezsp(...)` (`NcpNvRecords`);
- прошивка: `tbr-hub` — только `zrhp`; `zrh-donglem` собирается с hub-app
  `ezsp` и запускает `Backend::ezsp` на UART NCP;
- **`NcpNv` в hub-app**: начальное состояние записей по метке
  (`untagged`, `owned`, `unverified`, `foreign`), защита сохранённой сети
  EZSP перед `networkInit` (только собственная сеть записей поднимается,
  остальное удерживается до `network/adopt`, `network/reset` или
  `network/restore`; таблица — в [ezsp-backend.md](ezsp-backend.ru.md#сохранённые-сети));
  трафик устройств — только после совпадения отчёта текущей сессии, с
  ожиданием до 3 с после старта или конца сессии; флаг трафика несёт
  эпоху; `network/form` — только там, где нет сети и записи можно
  перезаписать (`Records::may_form`); восстановление проверяется бэкендом
  до любых изменений; `DeviceLeft` с `rejoin: Some(false)` (Leave самого
  устройства: ZRHP, ZNP) удаляет устройство, храня заданные пользователем
  имена и настройки до его возвращения (`hub_app::registry`), а с `None` (EZSP, сообщение
  родителя) оставляет недоступным с причиной `left`; на ZRHP NCP с чужой сетью (`Mismatch`) делает записи
  `unverified`, пока работает;
- тесты: `tests_backends` гоняет один набор на всех симулированных NCP;
  `hubctl --backend ezsp --sim`; CI-задача `hub-app-ezsp`;
- размер: около +4,6 КБ к образу tbr-hub 4 МБ (граница, обработка уходов,
  исправления ревью).

## 7. План миграции (небольшие PR, по порядку)
<!-- source: #7-migration-plan-small-prs-in-order sha256:fae3606f9483 -->

Порядок слияния: **#54 → #56 → #55**, затем этот план.

| PR | Изменение | Приёмка |
|---|---|---|
| **A** Базовые линии (только тесты) | `SimState.trace`; сценарий симулятора; golden-байты журнала и области каталога; golden JSON API | зелёный на `main` + #55 |
| **B** hub-store | перенос `hub-ncp/src/store`; собственный crc32c; реэкспорт; CRC каталога | журнал и каталог байт в байт; нет zigbee-zrhp в `cargo tree -p hub-store` |
| **C** hub-coord | типы и трейты; перенос ApsRequest/GP с реэкспортами | все зависимые компилируются без изменений |
| **F** Транспорт движка с тикетами | `RequestId`, `on_outcome`, `CoordError`; отложенные результаты API с тем же JSON | тесты hub-devices и hub-mqtt; golden обмена совпадает |
| **D** KvStore | реестр, последние состояния, автоматизации, каталог, OTA | golden журнала и последовательность вызовов KV совпадают |
| **E** `ZrhpAdmin` | администрирование, топология и OCB через `NetworkAdmin` | байты OCB и восстановления, JSON диагностики и топологии совпадают |
| **G** Coordinator ZRHP | насос, `CoordTransport`, `RadioControl`, конечные точки | golden обмена совпадает; приложение отвечает на API во время зависшего управляющего запроса |
| **H** Функции | `zrhp`, `start_backend`, проводка прошивки, hubctl, hub-mqtt | сборка без функций, проверка дерева, предел размера 4 МБ (H1 и H2 сделаны) |
| **I** Метки | `hub/owner`, миграция, защита KV, adopt/clear | непомеченный журнал → добавлен только `hub/owner`; матрица идентичности |
| **J** Отображение | возможности в `hub/info` и `network/info.capabilities`, исход доставки в результатах команд, testkit, документация | golden-файлы меняются только добавлениями |

## 8. Риски и нужные решения
<!-- source: #8-risks-and-decisions-needed sha256:60dc73382ab1 -->

1. Расширение таксономии ошибок (`Backend{code, kind}`) с сохранением кодов
   API.
2. Предел команд: 2048 в очереди или темп `refresh_unknown` в движке.
3. Барьеры: строгие для всех бэкендов или ослабить позже по типам
   запросов.
4. Сбои доставки: на тике 1 с или сразу (меняет тайминги повторов).
5. Правило идентичности: EPID плюс `key_id`, если известны оба; принимать
   только EPID, когда ключ не экспортируется?
6. Чужой реестр: имена API (`network/registry/adopt`, `clear`) и то, что
   `auto/` — сетевой ключ.
7. Ключи бэкенда: оставить `cfg/tx_power` на месте?
8. Кодек записей хоста ZRHP в образах EZSP/ZNP: оставить или за функцией?
9. RAM: бюджет внутренней памяти на стек насоса и слоты событий; измерить
   максимум на оборудовании.
10. Факты EZSP/ZNP: команды и раскладки EZSP закреплены для 13–18 по
    заголовкам SDK (8–12 добавлены позже); на реальном NCP Dongle Max
    прошёл основные пути (§5), тайминги колбэков под нагрузкой и экспорт
    ключа под Secure Vault ещё открыты. Столбец ZNP реализован и запускался
    на стике CC2652P ([znp-backend.md](znp-backend.ru.md)).
