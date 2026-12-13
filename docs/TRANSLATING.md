**English** | [Русский](TRANSLATING.ru.md)

# Translating the documentation

The documentation comes in English and Russian. English is the source of
truth; each translation is a separate file next to its source.

## Pairs

- `X.md` is English, `X.ru.md` is its Russian translation in the same
  directory.
- The first line of `X.md` is the language switch
  `**English** | [Русский](X.ru.md)`.
- The first line of `X.ru.md` is `[English](X.md) | **Русский**`, the second
  is the source stamp
  `<!-- source: X.md sha256:<first 12 hex of sha256 of X.md> -->`: the
  version of `X.md` the translation follows.
- Change the English file first. Update the translation in the same pull
  request when you can; otherwise the stale stamp shows that it needs work.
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
python3 tools/docs_i18n_check.py --list-untranslated  # English files without a pair
```

- Errors (CI fails): a file listed in [`i18n-scope.txt`](i18n-scope.txt)
  without its `X.ru.md`; an `X.ru.md` without its `X.md`; a missing or
  wrong language switch or stamp line; a relative link or anchor that does
  not resolve, in either language (a link may wrap across lines).
- Warning (CI passes, with a `::warning::` annotation): the stamp no longer
  matches `X.md`, so the translation may be stale. Update the translation,
  then run `--stamp` on it. Also a warning: an `X.ru.md` linking an English
  file whose `.ru.md` pair exists.
- Any English file that has an `X.ru.md` is checked as a pair, listed in
  the scope or not. [`i18n-exclude.txt`](i18n-exclude.txt) lists files
  that are never checked: the changelog, generated and vendored files.

To add a translation: write `X.ru.md` with the two header lines, add the
switch line to `X.md`, run `--stamp X.ru.md`, then the checker. Add `X.md`
to `docs/i18n-scope.txt` when the pair must stay.
