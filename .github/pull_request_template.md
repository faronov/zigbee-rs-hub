## Problem

## Change

## Tests

## Checklist

- [ ] User-visible change: a changelog fragment `changelog.d/<slug>.md` (not `CHANGELOG.md`; CONTRIBUTING.md, "Changelog")
- [ ] Docs changed in both languages where possible; only the translated sections stamped (`tools/docs_i18n_check.py --stamp X.ru.md --only '#anchor'`)
- [ ] New registry/list entries on their own line, at their sorted place
- [ ] Tests for the changed behaviour; WebSocket API 1.x compatible
- [ ] `tools/precheck` passed before the push; its summary below (CONTRIBUTING.md, "Before pushing")
- [ ] CI green

## Local pre-push check

<!-- Paste the summary `tools/precheck` prints. -->
