**English** | [Русский](TRANSLATING.ru.md)

# Translating the documentation

The documentation comes in English and Russian. English is the source of
truth; each translation is a separate file next to its source.

## Pairs

- `X.md` is English, `X.ru.md` is its Russian translation in the same
  directory.
- The first line of `X.md` is the language switch
  `**English** | [Русский](X.ru.md)`.
- The first line of `X.ru.md` is `[English](X.md) | **Русский**`. The
  translation carries source stamps, one per section: the version of each
  section of `X.md` it follows (see [Section stamps](#section-stamps)).
- Change the English file first. Update the translation in the same pull
  request when you can; otherwise the stale stamps show which sections
  need work.
- Links in `X.ru.md` point to the `.ru.md` pair where one exists, else to
  the English file. Anchors (`#…`) follow the Russian headings.
- Code blocks, commands, file paths, API names, JSON and configuration keys
  and log lines stay as they are. Images are shared; translate the alt
  text.

## Russian style

- Natural technical Russian, short sentences, «вы» in instructions, no
  calques.
- Keep the English terms Russian-speaking Zigbee and Home Assistant users
  use: Zigbee, Home Assistant, ZHA, Zigbee2MQTT, NCP, RCP, OTA.
- Glossary: coordinator → «координатор», router → «роутер», end device →
  «конечное устройство», sleepy end device → «спящее конечное устройство
  (SED)», firmware → «прошивка», flash (verb) → «прошить», backup → «бэкап
  (резервная копия)» (both on first use), pairing/join → «подключение»,
  permit join → «разрешить подключение», web UI → «веб-интерфейс».
- UI labels stay as the UI shows them, in English and bold:
  **Settings › Firmware**.
- Russian number conventions: a decimal comma (2,6 с) and a non-breaking
  space before units.

## The checker

`tools/docs_i18n_check.py` (Python 3, standard library only) runs in CI:

```sh
python3 tools/docs_i18n_check.py                      # check all pairs
python3 tools/docs_i18n_check.py --stamp docs/ota.ru.md  # after updating a translation
python3 tools/docs_i18n_check.py --stamp docs/ota.ru.md --only '#image-store'  # just the sections you translated
python3 tools/docs_i18n_check.py --list-untranslated  # English files without a pair
```

- Errors (CI fails): a file listed in [`i18n-scope.txt`](i18n-scope.txt)
  without its `X.ru.md`; an `X.ru.md` without its `X.md`; a missing or
  wrong language switch; a missing introduction stamp (line 2) or a
  heading without its section stamp; a relative link or anchor that does
  not resolve, in either language (a link may wrap across lines).
- Warning (CI passes, with a `::warning::` annotation): a section stamp no
  longer matches its section of `X.md`, names a section `X.md` no longer
  has, or an English section has no stamp, so the translation may be
  stale; the warning names the sections. Update them, then run `--stamp`.
  Also a warning: an `X.ru.md` linking an English file whose `.ru.md` pair
  exists.
- Any English file that has an `X.ru.md` is checked as a pair, listed in
  the scope or not. [`i18n-exclude.txt`](i18n-exclude.txt) lists files
  that are never checked: the changelog, generated and vendored files.

To add a translation: write `X.ru.md` with the language switch, add the
switch line to `X.md`, run `--stamp X.ru.md` (it writes every stamp when
both files have as many headings), then the checker. Add `X.md` to
`docs/i18n-scope.txt` when the pair must stay.

## Section stamps

```markdown
[English](ota.md) | **Русский**
<!-- source: ota.md sha256:e3b0c44298fc -->

# Zigbee OTA Upgrade на хабе
<!-- source: #zigbee-ota-upgrade-on-the-hub sha256:cad20651c1cd -->
```

- Line 2 stamps the English text above the first heading (without the
  language switch; often empty).
- Every heading of `X.ru.md` is followed by the stamp of the English
  section it translates: its GitHub anchor and the first 12 hex digits of
  the SHA-256 of its text (from its heading to the next heading of any
  level, trailing spaces and surrounding blank lines left out). A Russian
  section that combines several English ones carries one stamp per line
  for each.
- `--stamp` writes the current hashes: of every section, or only of those
  given with `--only` (`#` alone: the introduction). A heading without a
  stamp is paired with the English heading at its position when both files
  have as many headings; otherwise add the stamp line by hand (any hash),
  then run `--stamp`.
- Stamp only what you translated. A section someone else changed in English
  stays stale until its translation is updated.

Why per section: one stamp for the whole file changed in every pull
request that touched the translation, so two pull requests translating
different parts of one document always conflicted on line 2. With a stamp
per section, they change different lines and merge cleanly, also in
GitHub's server-side merge (a custom git merge driver would not run there),
and the checker names the stale sections instead of the whole file. Two
pull requests that change the same section still conflict on its stamp,
as on its text: take either side, then run `--stamp` on the merged
translation ([CONTRIBUTING.md](../CONTRIBUTING.md#merge-conflicts)).
