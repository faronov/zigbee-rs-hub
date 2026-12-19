One file per user-visible change: `<slug>.md` with `### <Category>`
headings (New, Experimental, Changes, Fixes, Known limitations) and their
bullets, as in CHANGELOG.md. The release pull request assembles them
(`tools/changelog.py build --version X.Y.Z`). See CONTRIBUTING.md,
"Changelog".
