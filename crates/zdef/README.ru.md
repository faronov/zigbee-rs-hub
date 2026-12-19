[English](README.md) | **Русский**
<!-- source: README.md sha256:e3b0c44298fc -->

# zdef
<!-- source: #zdef sha256:3a0664e64832 -->

Описания устройств для zigbee-rs-hub: модель данных, её канонический CBOR,
виртуальная машина выражений, сопоставление, разрешение слоёв, банки
каталога и подписи. Спецификация:
[`docs/device-support.md`](../../docs/device-support.ru.md) (разделы 3,
6–9, 12, 13). `no_std` + `alloc`; функция `std` только добавляет реализации
`std::error::Error`.

Компилятор (`crates/zdefc`) построен на этом крейте; движок сущностей хаба
его потребляет. API ниже — это контракт между ними; изменения вносятся
осознанно и перечислены в истории этого файла.

## Обзор API
<!-- source: #api-overview sha256:84a7558feb2d -->

### Загрузка определения
<!-- source: #loading-a-definition sha256:c3b83eb5c8e3 -->

```rust
use zdef::{load, HubFeatures, Definition};

let def: Definition = zdef::load(&cbor, &HubFeatures::v1())?; // what the hub runs per load
// = codec::decode (strict deterministic CBOR: shortest heads, definite
//   lengths, sorted unique keys, known keys outside 64..127)
//   + validate() (fields, bindings, fragment rules, every expression verified)
//   + requires check against the hub's features
let def = zdef::load_canonical(&cbor, &hub)?;                  // + re-encode equality (uploads, zdefc)
let hash = zdef::ContentHash::of(&cbor);           // SHA-256, spec 8.6; `{:#}` = 8-byte short form
let bytes = def.encode()?;                         // canonical standalone CBOR
```

Нижний уровень: `codec::decode` (без проверки повторным кодированием),
`codec::decode_with` (форма каталога с таблицей строк банка),
`validate::validate`, `validate::compute_requires`, трейты `CborDecode` /
`CborEncode`.

### Модель (`zdef::model`)
<!-- source: #model-zdefmodel sha256:f7f2371e88b7 -->

`Definition { kind: Definition|Fragment, major, id, revision, vendor, model,
description, match_, white_label, requires, device, generic, endpoints,
tuya, configure, entities, gp, ignore, consts, source, mfr, priority,
self_description, templates, x_wasm, ext }`. Закрытые множества — это
перечисления из `zdef::enums` (`Power`, `Mode`, `SelfDescription`,
`TimeSync`, `TuyaSend`, `LogicalType`, `BatteryCurve`, `CodecName`,
`ScheduleVariant`, `TemplateName`), кодируемые целыми числами.

`Entity` хранит поля, которые использует большинство сущностей, прямо в
себе (`key`, `platform`, `device_class`/`unit` как `TableRef` в
`enums::DEVICE_CLASSES`/`UNITS`, `state_class`, `category`, `ep`,
`precision`, `access`, `enabled`, привязки `zcl`/`tuya`/`gp`, `from`,
`mul`, `div`, `offset`, `invalid`, `min`, `max`, `step`, `report`, `map`),
а остальные — отдельно в `more: Option<Box<EntityMore>>` (`name`,
`struct_`, `to`, `value_on`/`value_off`, `mode`, `reset_after`, `parts`,
`event_types`, `triggers`, `press`, `codec`, `present_if`, `attrs`, `hub`,
`invert`, `ext`; используется примерно 7 % сущностей каталога). Чтение —
через `e.more()` (пустой статический блок, если его нет), запись — через
`e.more_mut()`, пустой блок удаляет `e.compact()`.
Строки разрешены: упакованные имена Tuya, индексы white-label и ссылки на
константы в `event_types`/`attrs` в модели — обычные строки. Ключи `parts`
— это ключи частей `keys::SUB` (`entity.part("target_temperature")`).

Выражения — это байт-код `Expr(Vec<u8>)`, константы которого живут в
`Definition::consts`; `Entity::for_each_expr` обходит их вместе с их
`expr::Site`.

### Выражения (`zdef::expr`)
<!-- source: #expressions-zdefexpr sha256:78938e6f7f3f -->

```rust
let ctx = zdef::validate::context_for(entity, Site::From, is_gp);
let ty = zdef::expr::verify(expr.code(), &def.consts, &ctx)?;   // done by validate()

let mut vm = zdef::expr::Vm::new();                             // 512 B arena; reuse it
let v = vm.eval_or_null(expr.code(), &def.consts, &Inputs::x(Value::Int(raw)), &host);
// or vm.eval(..) -> Result<Value, EvalError>; an Err means state `null` + error counter (spec 7.1)
```

`Host<'a>` предоставляет `state.<key>`, `opt.<key>`, `gpd.*`, `fp.*`,
`now()`, `tz_offset()` и `battery_percent(mV)`; у каждого метода есть
реализация по умолчанию `Null`/`None`. `Inputs { x, payload, last }`.
Значения: `Null, Bool, Int(i64), Float(f64), Str(&str), Bytes(&[u8])`.

Ограничения: программа ≤ 255 Б, стек 16, 8 локальных переменных, строки
≤ 64 Б, переходы только вперёд (не более `len` шагов). ВМ проверяет границы
везде, поэтому непроверенные байты возвращают `EvalError::Malformed`, а не
вызывают панику.

### Сопоставление (`zdef::matching`)
<!-- source: #matching-zdefmatching sha256:c01e204462ea -->

```rust
let fp = Fingerprint { manufacturer_name, model_id, mfr_code, endpoints, .. };
let score = def.match_score(Identity::Zigbee(&fp));             // Option<u16>, spec 3.3 table
let best = select_best(&[(Source::Catalog, &a), (Source::Fetched, &b)],
                       Identity::Zigbee(&fp), &HubFeatures::v1(), Some(&mut skipped));
let hashes = lookup_hashes(Identity::Gp(&gpfp));                // bank index lookups
```

Имена сравниваются точно после отбрасывания завершающих NUL и пробелов,
кроме модели в условии только из имён моделей (`folds_model`, `zigbeeModel`
zhc): она сравнивается без учёта регистра ASCII; поддерживаются `{prefix}`
и `{any: [...]}` (списки Tuya `_TZE…`). Условия GP
сопоставляют DeviceID, Manufacturer ID, Model ID с маской, диапазон SrcID,
префикс IEEE, подмножества команд и кластеров. `Fingerprint::hash16()` —
хеш отпечатка из раздела 3.2 спецификации.

### Разрешение (`zdef::resolve`)
<!-- source: #resolution-zdefresolve sha256:bc3fe320d6bb -->

```rust
let res = resolve(&Layers { generic: &tier_a_entities, generic_consts: &[],
                            catalog: Some((Source::Catalog, &cat)),
                            self_description: Some(&schema), user: None,
                            overrides: Some(&ov) },
                  Target::Zigbee(&fp));
for e in &res.entities { /* e.ep, e.entity, e.source, e.consts, e.patched */ }
```

Приоритет: пользователь > самоописание > каталог > общий уровень;
пользовательское определение заменяет определение из каталога;
`self_description: under|ignore` понижает или отбрасывает слой 3. Слияние
идёт по `(endpoint, key)`; `generic.exclude/disable/only_endpoints/patch`;
поля устройства сливаются по полям; `present_if` вычисляется по отпечатку
или идентичности GP; конечные точки по умолчанию следуют разделу 6.3
спецификации (GP: 242).

### Банки и подписи (`zdef::bank`, `zdef::sign`)
<!-- source: #banks-and-signatures-zdefbank-zdefsign sha256:592320b60d95 -->

```rust
let bank = Bank::parse(&bytes)?;
bank.verify(&[TrustedKey::new(PUBLIC_KEY)])?;          // body SHA-256 + COSE_Sign1 Ed25519
let mut inf = MinizInflate::new();                     // feature `miniz`, or a ROM-tinfl `Inflate` impl
// without `soft-sha256`: bank.verify_with::<HwSha>(..), TrustedKey::new_with::<HwSha>(..)
let strings = bank.load_strings(&mut inf)?;
let mut buf = [0u8; BLOCK_MAX];
for h in lookup_hashes(id) {
    for e in bank.lookup(h) { let def = bank.load(&mut inf, &strings, &e, &mut buf)?; /* re-check + score */ }
}
let manifest = Manifest::verify(&manifest_cose, &keys)?;
```

Записи шардов несут `key_hashes` (одна запись на определение и шард);
`Manifest` добавляет `content` (дайджест всех хешей содержимого
определений) и `source`, `ManifestAsset` добавляет `definitions` и
`generation`; оба реализуют `Default`.

### Функции (features)
<!-- source: #features sha256:58ddac76fc41 -->

`default = ["bank", "sign", "miniz", "soft-sha256"]`. Сборка хаба может
использовать `default-features = false, features = ["bank", "sign"]` и сама
предоставить SHA-256 (`hash::Sha256`, например аппаратный ускоритель S3 или
mbedTLS) и распаковку (`bank::Inflate`, например ROM `tinfl`); функции
`*_with::<H>` принимают реализацию SHA-256. `std` добавляет реализации
`std::error::Error`.

## Размеры
<!-- source: #sizes sha256:72ccdf0752d3 -->

См. [`docs/zdef.md`](../../docs/zdef.ru.md): размер кода по точкам входа
на xtensa-esp32s3 (`tools/zdef-size/measure.sh`) и RAM на одно загруженное
определение.

## История API
<!-- source: #api-history sha256:574bd606d5c0 -->

- 2026-11-20: первая версия (`2344439`).
- 2026-11-20: `load` больше не кодирует повторно (образ хаба меньше);
  добавлен `load_canonical` со старым поведением. В остальном менялось
  только внутреннее устройство декодера.
- 2026-11-20 (`zdef-size`): заморозка v1. Закрытые множества строк стали
  целочисленными перечислениями; редкие поля `Entity` переехали в
  `EntityMore` (`e.more()`, `e.more_mut()`); `ValidationError { path:
  ErrPath, message: &'static str, verify, feature }` с `Display` (в крейте
  нет `format!`); параметры расписаний `Codec` (`TuyaScheduleDay { day,
  transitions, variant }`, `TuyaScheduleWeek(ScheduleWeek)`),
  `StructBinding.codec: CodecName`; `TuyaQuery { configure, announce,
  interval_s }`; `Battery::Curve(BatteryCurve)`; `ConfigureOp::Cmd {
  payload }`; `MatchClause { logical_type, ext }`; `Definition.templates`;
  `GpFingerprint { switch_info, security_level }` (`GpFingerprint::new`);
  оценки GP без надбавок; `IndexKey::Manufacturer`;
  `ShardRecord.key_hashes`; `content`/`source` манифеста и
  `definitions`/`generation` банка; функции `bank`, `sign`, `miniz`,
  `soft-sha256` с трейтами `Sha256`/`Inflate`; `num::format_number`
  (`str()` без `core::fmt`); `LoadError::Requires` называет функцию.
