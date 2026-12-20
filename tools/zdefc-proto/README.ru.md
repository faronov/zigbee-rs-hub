[English](README.md) | **Русский**
<!-- source: README.md sha256:e3b0c44298fc -->

# zdefc-proto
<!-- source: #zdefc-proto sha256:3ea009b4cec0 -->

Прототип `zdefc`, компилятора определений (YAML → CBOR), на Python. Формат
описан в [`docs/device-support.md`](../../docs/device-support.ru.md).
Прототип служил для проверки формата на реальных определениях и для
измерения размеров кодирования. Рабочий компилятор — это
[`crates/zdefc`](../../crates/zdefc) (Rust, CLI и WebAssembly), он
использует общий с хабом крейт [`crates/zdef`](../../crates/zdef/README.ru.md).
Его golden-тесты сравнивают результат с выводом этого прототипа, который
лежит в `crates/zdefc/tests/golden/proto/` (байт в байт для 12 из 13
примеров; отличия перечислены в [`docs/zdef.md`](../../docs/zdef.ru.md)).

## Использование
<!-- source: #use sha256:b565da17d94e -->

Нужен Python 3 с `PyYAML` и `cbor2` (`pip install pyyaml cbor2`).

```sh
python3 tools/zdefc-proto/zdefc.py measure definitions/examples   # size table (spec appendix 20)
python3 tools/zdefc-proto/zdefc.py compile definitions/examples/innr-sp120.yaml > innr.cbor
python3 tools/zdefc-proto/zdefc.py expr 'x > 130536 ? 0 : x - 65536'
# 18 01 03 d0 f7 0f 34 3d 04 02 00 3c 06 01 03 80 80 08 11 consts: []
```

## Что реализовано
<!-- source: #what-it-implements sha256:36f958c2768a -->

| Раздел спецификации | Реализовано |
|---|---|
| 7.2 грамматика | все операторы с приоритетами Rust, `?:`, `??`, индексация байтов, вызовы, `lookup` с литералом словаря и значением по умолчанию |
| 7.5 байт-код | таблица опкодов, непосредственные значения LEB128 / zig-zag, переходы только вперёд, один пул констант на определение, предел 255 байт |
| 8.1 CBOR | базовое детерминированное кодирование (каноническое `cbor2`), целочисленные ключи, целые числа как целые, более короткая из форм IEEE float и десятичной дроби с тегом 4 |
| 8.2 таблицы ключей | таблицы прототипа (верхний уровень, сущность, вложенные словари) |
| 8.3 перечисления | платформа, класс устройства, единица, класс состояния, категория, доступ, тип ZCL, тип DP Tuya (подмножества таблиц HA) |
| 8.4 строки | упакованные имена производителей Tuya, индексы имён white-label |
| 8.3 закрытые множества | `power`, `mode`, `self_description`, `time_sync`, `send`, `query` (битовая маска + `interval_s`), `logical_type`, кривые батареи, кодеки и варианты расписаний как целые числа (заморозка v1) |

## Чего в нём нет
<!-- source: #what-it-leaves-out sha256:c6ac63a7d4f8 -->

- `let`, статической проверки типов и верификатора байт-кода (7.5);
- полных таблиц классов устройств и единиц HA и правил их сочетания (4.4);
- вычисления `requires` (8.5) и проверки по схеме CDDL
  (`schema/zdef-v1.cddl` будет жить в `faronov/zigbee-rs-definitions`);
- формы каталога со ссылками на общие строки и сборки банков (8.4, 9.1);
- сообщений об ошибках с номерами строк YAML.

Его таблицы ключей не нормативны: таблицы v1 находятся в
`crates/zdef/src/keys.rs`.
