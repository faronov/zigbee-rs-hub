[English](README.md) | **Русский**
<!-- source: README.md sha256:e3b0c44298fc -->

# Реестр плат
<!-- source: #board-registry sha256:ad35c3773fcc -->

В этом каталоге лежат декларативные описания оборудования, на котором работает хаб ([RFC 0001](../docs/rfc/0001-declarative-board-definitions.ru.md)). Это обычный TOML; его читает на хосте компилятор плат (`tools/boardc`). Никакая прошивка не читает эти файлы во время работы.

```
boards/
  schema/       JSON Schemas of the files below (generated: `cargo run -q --bin boardc -- schema`; never edit)
  chips/        silicon facts: GPIO capabilities, strapping pins, flash/PSRAM pins
  boards/<vendor>/<board>.toml   one physical board: host, NCP, the link between them,
                Ethernet, LEDs, button, buzzer, UART switch, PTA, hardware present but not
                driven, module variants, and where every pin comes from
  layouts/      partition tables
  images/       release images: one firmware build for one board (release id = update channel,
                firmware name, edition, manifest texts, crate, target dir, sdkconfig list, updater)
  generated/    images.json: every image resolved against its board, chip and layout, for the
                release tools and CI; resources.json: hub-core's resource profiles' task stacks, for
                the stack gates; sdkconfig/*.defaults: each image's board fragment, the flash, PSRAM
                and chip revision settings, last in its sdkconfig list (generated:
                `cargo run -q --bin boardc -- gen`; never edit)
```

Кратко по каталогам: `schema/` — JSON Schemas (генерируются, не редактировать);
`chips/` — факты о кристаллах (возможности GPIO, strapping-пины, пины flash/PSRAM);
`boards/<vendor>/<board>.toml` — одна физическая плата (хост, NCP, связь между ними,
Ethernet, светодиоды, кнопка, зуммер, переключатель UART, PTA, присутствующее, но не
управляемое оборудование, варианты модулей и источник каждого пина); `layouts/` —
таблицы разделов; `images/` — релизные образы (одна сборка прошивки для одной платы);
`generated/` — `images.json`, `resources.json` и `sdkconfig/*.defaults`: фрагмент платы для каждого образа (настройки flash, PSRAM и ревизии кристалла, последний в его списке sdkconfig); генерируются, не редактировать.

## Команды
<!-- source: #commands sha256:ea8aa957f7a7 -->

Запускайте из корня репозитория (`boardc` — хостовый крейт workspace, `tools/boardc`):

```sh
cargo run -q --bin boardc -- list                 # boards, layouts and images
cargo run -q --bin boardc -- validate             # findings; exit 1 on an error (--strict: also on a warning)
cargo run -q --bin boardc -- inspect thread-br    # the BoardProfile a board lowers to, its pins, its check
cargo run -q --bin boardc -- plan avatto-gw90     # how an image is built and released (--json: its images.json entry)
cargo run -q --bin boardc -- schema               # regenerate boards/schema after changing tools/boardc/src/model.rs
cargo run -q --bin boardc -- gen                  # regenerate hub-core's profile constants and boards/generated/images.json
```

CI запускает `validate`, `schema --check`, `gen --check` и тесты компилятора.

## Правила
<!-- source: #rules sha256:a5bdd9d48145 -->

- **Id неизменны.** `id` платы — её аппаратный id. Из него хаб выводит своё имя хоста и имя точки доступа для настройки (`zrh-<id>-xxxx`), поэтому id выпущенной платы никогда не переименовывается. Если в новой ревизии печатной платы меняется разводка, плата получает новый файл с новым id.
- **У каждого пина есть источник** (`sources`): схема, чтение регистров реального экземпляра или прошивка производителя. `status` говорит, насколько это подтверждено: `hil-qualified`, `field-tested`, `bring-up` или `untested`.
- **Неуправляемое оборудование объявляется, а не опускается.** RTC, лишний светодиод или тестовую площадку, которыми не управляет ни одна прошивка, укажите в `[[present]]`. Валидатор сверит их пины с управляемыми.
- **Id релизов и имена прошивок тоже неизменны.** `id` образа — его канал обновлений (по нему ищут проверка обновлений хаба и его updater); `firmware` — префикс версии приложения (`zrh-gw90-<version>`) и релизных файлов. Образы одной платы могут делить имя прошивки (редакция, режим PSRAM); образы разных плат — никогда. Образ платы, которая не `hil-qualified` и не `field-tested`, должен быть `experimental`. Его записи в релизном манифесте содержат `"hardware_tested": false` (решение Q2 в RFC 0001): веб-прошивальщик спрашивает подтверждение перед установкой.
- **Неизвестные ключи — ошибка.** Редакторы, которые читают строку `#:schema` (Taplo / Even Better TOML), показывают схему прямо при наборе.

## Состояние
<!-- source: #status sha256:cf12dc3af18e -->

Никакая прошивка не читает эти файлы ни при сборке, ни во время работы: `boardc gen` записывает из них то, что использует прошивка, и сгенерированные файлы коммитятся. `tools/boardc/tests/equality.rs` проверяет, что реестр и поставляемые данные совпадают:
- каждая плата превращается ровно в свою константу `hub_core::profile`;
- файлы кристаллов содержат факты `HostChip`;
- раскладки совпадают с CSV разделов в дереве и константами раскладок hub-core.

Константы `hub_core::profile` генерируются из файлов плат (`crates/hub-core/src/generated/profiles.rs`).

У каждого выпускаемого образа есть файл образа (шесть у платы Thread BR, два у ZBBridge-PR2, один у AVATTO GW90-TI, два у HMG-01 Plus, один у Zigbee Bridge Pro, один у eWeLink ZB-GW03, один у Egony S3-MG21, один у SONOFF Dongle-MP10 и два у Dongle Max). `tools/release-images.py` берёт релизные таблицы из `generated/images.json` (`tables_from_images`; `passport.py` и `release-notes.py` читают их через него). `tools/boardc/tests/images.rs` сверяет каждый образ с его крейтом (пакет, бинарник, список sdkconfig, профиль), его итоговым sdkconfig (версия приложения, размер, режим и частота flash, PSRAM и её режим, минимальная ревизия кристалла), с `tools/build-hub-firmware.sh` (`tools/test_hub_build.py` запускает его с подставным cargo для каждого собираемого образа и каждого updater) и с workflow (релизные сборки и их features, целевые каталоги, размеры слотов); `tools/test_release_images.py` проверяет таблицы, полученные из `generated/images.json`, и записи манифеста, которые `release-images.py` пишет по ним.

Меняете профиль, CSV разделов, файл платы или образа либо релизную таблицу — меняйте парный файл в том же PR. Следующие шаги перечислены в RFC 0001 §17.

## Изменение типа, который пишет генератор
<!-- source: #changing-a-type-the-generator-writes sha256:df6ac0e43b5e -->

`tools/boardc` линкует hub-core, а hub-core включает `crates/hub-core/src/generated/profiles.rs`. Когда меняется тип поля `BoardProfile`, устаревший сгенерированный файл не даёт собрать hub-core, а значит, и `boardc`. Поправьте сгенерированный файл ровно настолько, чтобы он компилировался (например, задайте новому полю временное значение), затем запустите `cargo run -q --bin boardc -- gen`. Команда перепишет файл по файлам плат. `gen --check` в CI падает, пока сгенерированный файл не совпадёт с файлами плат.
