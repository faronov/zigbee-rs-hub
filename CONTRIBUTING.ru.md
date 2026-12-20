[English](CONTRIBUTING.md) | **Русский**
<!-- source: CONTRIBUTING.md sha256:e3b0c44298fc -->

# Участие в разработке
<!-- source: #contributing sha256:f18eb05c0859 -->

Обычно открыто сразу несколько pull request, и сливаются они друг за
другом. Файлы, которые раньше трогало каждое изменение (журнал изменений,
отметки источника переводов, реестры фиксированной длины), устроены так,
чтобы независимые pull request меняли разные строки и сливались без
конфликтов. Здесь — как это сохранить.

## Чек-лист pull request
<!-- source: #pull-request-checklist sha256:9e76d968c325 -->

- Одна тема на pull request; CI зелёный (`gh pr checks <n>`).
- Перед push на вашей машине прошёл `tools/precheck`, и его сводка — в
  описании pull request ([Перед push](#перед-push-toolsprecheck)).
- У изменения, заметного пользователю, есть фрагмент журнала
  (`changelog.d/<slug>.md`, [Журнал изменений](#журнал-изменений)). Не
  правьте `CHANGELOG.md`: его меняет только pull request релиза.
- Документация идёт парами: измените `X.md`, обновите `X.ru.md`, если
  можете, и отметьте только переведённые разделы
  (`python3 tools/docs_i18n_check.py --stamp X.ru.md --only '#anchor'`,
  [docs/TRANSLATING.ru.md](docs/TRANSLATING.ru.md#отметки-разделов)).
- Запись, добавленная в реестр или список, — на отдельной строке и на своём
  месте по сортировке ([Реестры и списки](#реестры-и-списки)).
- Тесты на изменённое поведение; WebSocket API 1.x остаётся совместимым
  ([docs/api.ru.md](docs/api.ru.md)).

## Перед push: `tools/precheck`
<!-- source: #before-pushing-toolsprecheck sha256:3272d5db5ede -->

Запустите на своей машине задачи, которые CI запустил бы для вашей ветки,
до push (сначала закоммитьте: проверяется `HEAD`) и вставьте напечатанную
сводку в описание pull request; обновляйте её при следующих push:

```sh
tools/precheck            # задачи, которые выбирают ваши изменения, как их выбирает CI
tools/precheck --quick    # только тесты на хосте, пока вы работаете
```

Задачи образов pull request идут в CI час и больше, дольше, когда ждут в
очереди; проверка, прошедшая здесь до push, позволяет сразу начать ревью.
CI всё равно запускается на pull request, а после слияния в `main` идут
все задачи. [docs/ci.ru.md](docs/ci.ru.md#перед-push-toolsprecheck)
объясняет, что он запускает, что пропускает на вашей машине и где
собирает. Агентам, пишущим код: [AGENTS.md](AGENTS.md).

## Журнал изменений
<!-- source: #changelog sha256:77df1ebdc94c -->

Каждый pull request с изменением, заметным пользователю, добавляет свой
файл `changelog.d/<slug>.md` (строчные латинские буквы, цифры, `-`, `_`,
`.`; имя ветки — хороший slug). В нём одна или несколько категорий:
заголовок `### <Category>` и маркированный список, написанный так же, как
записи `CHANGELOG.md` (по-английски):

```markdown
### Fixes

- **The radio card shows the update again** (#123). What was wrong, what
  the user sees now, and where the details are
  ([docs/ncp-update.md](docs/ncp-update.md)).
```

- Категории: `New`, `Experimental`, `Changes`, `Fixes`,
  `Known limitations`. Сводку релиза, Highlights, «Upgrading from …» и
  «Tested on hardware» пишут в pull request релиза.
- Ссылки — относительно корня репозитория, как в `CHANGELOG.md`.
- `python3 tools/changelog.py check` (CI) проверяет формат фрагментов и то,
  что в `CHANGELOG.md` нет раздела Unreleased.
- Следующий pull request может править или удалить ещё не выпущенный
  фрагмент (например, при доработке того же изменения).

Pull request релиза запускает
`python3 tools/changelog.py build --version X.Y.Z`: он записывает
`## X.Y.Z (дата)` над предыдущим релизом с записями всех фрагментов по
категориям (последние добавленные — первыми) и удаляет фрагменты;
`python3 tools/changelog.py preview --version X.Y.Z` показывает раздел,
ничего не записывая. Остальное о релизе — в
[docs/building.ru.md](docs/building.ru.md#как-выпустить-релиз).

## Реестры и списки
<!-- source: #registries-and-lists sha256:4c79e305d378 -->

Списки, в которые добавляет большинство функций, — срезы (`&[T]`, а не
`[T; N]`: два pull request, каждый из которых добавляет запись, оба
увеличили бы `N` и вместе сломали бы сборку), по записи на строку, с
запятой в конце и по порядку сортировки, так что два добавления попадают
на разные строки:

- `crates/hub-web/src/variant.rs` (`SECTIONS` и `Features::sections`, его
  длина — `SECTIONS.len()`), `crates/hub-web/src/bundle.rs` (`SOURCES`,
  `modules`), `crates/hub-web/src/lib.rs` (`MODULE_BUDGETS`);
- `crates/hub-core/src/profile.rs` (`ALL`);
- `crates/hub-app/tests/lite_retained.rs` (`BASELINE`);
- `tools/ci-changes.py` (`NO_BUILD`, `RELEASE_INPUTS`) и список тестов
  Python в задаче проверок (`tools/ci/docs.sh`, шаг `python-tools`);
- `members` и `default-members` в `Cargo.toml` и списки функций, которые
  меняются чаще всего (`default`, `app`, `lite*` у крейтов прошивок и
  hub-app).

Новый список такого рода оформляйте так же.

## Конфликты слияния
<!-- source: #merge-conflicts sha256:6fdf5fb67aab -->

Что ещё может конфликтовать и как это разрешить:

- **Журнал изменений**: ничего, если только у двух фрагментов не одно имя:
  переименуйте один.
- **Отметки переводов**: только если оба pull request изменили один и тот
  же раздел. Возьмите любую сторону отметки, слейте текст, затем выполните
  `python3 tools/docs_i18n_check.py --stamp X.ru.md --only '#anchor'` для
  этого раздела, если слитый перевод покрывает оба изменения (иначе
  оставьте его устаревшим: CI лишь предупреждает).
- **Реестры и списки**: оставьте обе записи, каждую на своём месте по
  сортировке.
- **Сгенерированные файлы**: возьмите версию базовой ветки и
  сгенерируйте заново: `Cargo.lock` (любая команда `cargo`), схему API
  (`UPDATE_GOLDENS=1 cargo test -p hub-app --features advanced --lib
  tests_api_schema`, затем `python3 tools/api_schema.py generate`),
  профили плат (`cargo run --bin boardc -- gen`), `docs/compatibility.md`
  (`python3 tools/passport.py --docs docs/compatibility.md`), эталоны
  (golden) — тестом, которому они принадлежат, с `UPDATE_GOLDENS=1`.
- **Смысловые конфликты**, которых git не видит: два pull request, каждый
  из которых поднимает младшую версию API (`API_VERSION`) или базовую
  линию размера или памяти. Тот, что сливается вторым, делает rebase и
  поднимает её ещё раз.

Ветка, начатая до такого устройства (запись под `## Unreleased`, отметка
всего файла в строке 2 у `X.ru.md`): возьмите `CHANGELOG.md` базовой ветки
(`git checkout origin/main -- CHANGELOG.md`) и перенесите запись в
`changelog.d/<slug>.md`; в каждом переводе возьмите отметки базовой ветки,
затем выполните `--stamp X.ru.md --only` с разделами, которые ветка
перевела.
