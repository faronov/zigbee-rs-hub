[English](README.md) | **Русский**
<!-- source: README.md sha256:e3b0c44298fc -->

# boardc: прототип RFC 0001
<!-- source: #boardc-rfc-0001-proof-of-concept sha256:cde21e0c0583 -->

Исследовательский код для [RFC 0001: декларативные описания плат](../../docs/rfc/0001-declarative-board-definitions.ru.md).
**Это не рабочий код, и он заморожен:** поддерживаемые компилятор плат и
реестр — это `tools/boardc` и `boards/` (RFC 0001, начиная с PR 2).
Прототип подключает hub-core в том виде, в каком он был при написании RFC
(git rev `99fde27d`), поэтому продолжает собираться, когда типы hub-core
меняются. Его тесты читают и текущее дерево (скрипт сборки, CSV разделов,
таблицы релизов), поэтому могут начать падать, когда те изменятся. Это
отдельное рабочее пространство Cargo (`[workspace]` в его `Cargo.toml`), а
не член рабочего пространства репозитория. Ни одна сборка прошивки и ни
одна задача CI его не используют, и он не меняет ни одного образа
прошивки.

```sh
cd research/boardc
cargo test                          # the claims below, as tests
cargo run -- list                   # boards, layouts, images
cargo run -- validate               # findings (errors / warnings / info)
cargo run -- inspect avatto-gw90    # the lowered BoardProfile and its pins
cargo run -- gen-rust               # golden/profiles.rs
cargo run -- gen-csv safeboot-16mb  # a partition table from its definition
cargo run -- plan sonoff-zbbridge-pr2-matter
cargo run -- schema                 # defs/schema/*.schema.json (generated)
```

Рабочему пространству нужен Rust 1.97 (`rust-version` hub-core).
Прототип проверен на 1.98.

## Что он показывает
<!-- source: #what-it-shows sha256:ae877e177ecb -->

| Утверждение | Тест (`tests/equivalence.rs`) |
|---|---|
| Каждый из 7 файлов плат (`defs/boards`) после понижения даёт ровно ту константу `hub_core::profile`, что поставляется, и у каждого поставляемого профиля есть файл | `every_board_lowers_to_the_shipped_profile` |
| `golden/profiles.rs` детерминирован, закоммичен и актуален. Он компилируется вместе с hub-core, и его константы равны поставляемым | `generated_source_is_committed_deterministic_and_equal` |
| Файлы чипов содержат те же факты о выводах, что и hub-core, для каждого GPIO 0–63: возможности `HostChip`, strapping-выводы, зарезервированные выводы и UART0; выводы octal-PSRAM так, как их видит `is_reserved`; выводы USB так, как их отвергает `check()`; выводы данных RMII. Их цели Rust совпадают с целями скрипта сборки | `chip_files_hold_the_host_chip_facts` |
| Файлы разметок содержат ровно строки разделов из CSV дерева: 7 из 8 файлов, все, кроме промежуточной таблицы lite из 0.5.0. Два из 7 используют одну таблицу. Разметки согласуются с константами `layout::{safeboot16, lite}` в hub-core, а сгенерированный CSV разбирается обратно в ту же таблицу | `layout_files_hold_the_partition_tables` |
| Файлы образов воспроизводят сегодняшние входные данные сборки: для образов tbr-hub — всю команду `tools/build-hub-firmware.sh` (наслоение sdkconfig, каталог сборки, полный список функций); для образов шлюза — метаданные esp-idf-sys крейта и сборку `hub-release.yml` в каталоге сборки; каталог сборки и функции программы обновления; идентификатор релиза, имя прошивки и функции манифеста из `tools/release-images.py`; семейство приложения из sdkconfig | `images_reproduce_todays_build_inputs` |
| Выводы PSRAM ZBBridge-P равны значениям в sdkconfig его образа | `the_zigbee_bridge_pro_psram_pins_are_its_sdkconfigs` |
| Проверка ловит конфликты выводов, выходы на выводах «только вход», PSRAM GW90-TI, объявленную пригодной, одностороннее управление потоком, линии PTA на управляемых выводах, octal PSRAM на ESP32, разметку, которая не помещается, octal PSRAM в варианте, наборы светодиодов без драйвера, редакции, которые плата не может запустить (PSRAM, чип, минимальный объём флеш-памяти), профили ресурсов с PSRAM без PSRAM, а также невыровненные или перекрывающиеся разделы | `validation_catches_*`, `layout_checks` |
| Неизвестные ключи, отсутствующие поля и неверные значения перечислений отвергаются | `malformed_files_are_refused` |
| Закоммиченные JSON Schema совпадают со сгенерированными (Taplo/VS Code читают их через `#:schema`) | `committed_schemas_are_generated` |

## Чего он не делает
<!-- source: #what-it-does-not-do sha256:54c50c69b065 -->

- Не генерирует фрагменты sdkconfig, `release-manifest.json`, матрицу CI и
  метаданные веб-прошивальщика.
- Не трогает ни один крейт прошивки. `golden/profiles.rs` сравнивается с
  hub-core, но не используется им.
- Не запускался на оборудовании. Файлы плат несут собственное происхождение
  профилей (`sources`, `status`).
