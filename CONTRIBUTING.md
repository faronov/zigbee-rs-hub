**English** | [Русский](CONTRIBUTING.ru.md)

# Contributing

Several pull requests are usually open at once and merged one after the
other. The files every change used to touch (the changelog, the
translations' source stamps, fixed-length registries) are laid out so that
independent pull requests change different lines and merge without
conflicts. This page is how to keep it that way.

## Pull request checklist

- One topic per pull request; CI green (`gh pr checks <n>`).
- Before pushing, `tools/precheck` passed on your machine and its summary
  is in the pull request's description
  ([Before pushing](#before-pushing-toolsprecheck)).
- A user-visible change has a changelog fragment
  (`changelog.d/<slug>.md`, [Changelog](#changelog)). Do not edit
  `CHANGELOG.md`: only the release pull request does.
- Documentation comes in pairs: change `X.md`, update `X.ru.md` when you
  can and stamp only the sections you translated
  (`python3 tools/docs_i18n_check.py --stamp X.ru.md --only '#anchor'`,
  [docs/TRANSLATING.md](docs/TRANSLATING.md#section-stamps)).
- An entry added to a registry or list goes on its own line, at its sorted
  place ([Registries and lists](#registries-and-lists)).
- Tests for the changed behaviour; the WebSocket API 1.x stays compatible
  ([docs/api.md](docs/api.md)).

## Before pushing: `tools/precheck`

Run the jobs CI would run for your branch on your machine before you push
(commit first: it checks `HEAD`), and paste the summary it prints into the
pull request's description; update it when you push again:

```sh
tools/precheck            # the jobs your changes select, as CI selects them
tools/precheck --quick    # the host tests only, while you work
```

A pull request's image jobs take an hour or more in CI, longer when they
queue; a check that passed here before the push lets the review start at
once. CI still runs on the pull request, and every job runs on `main`
after the merge. [docs/ci.md](docs/ci.md#before-pushing-toolsprecheck)
explains what it runs, what it skips on your machine and where it builds.
Coding agents: [AGENTS.md](AGENTS.md).

## Changelog

Each pull request with a user-visible change adds its own file,
`changelog.d/<slug>.md` (lowercase letters, digits, `-`, `_`, `.`; the
branch name is a good slug). It holds one or more categories, each a
`### <Category>` heading and its bullet list:

```markdown
### Fixes

- The radio card shows the update again ([#123](https://github.com/faronov/zigbee-rs-hub/pull/123))
```

- **One line per change**, at most 40 words, in the words of a user: what
  he can do now or what works again. A link leads to the details. How it
  was before, internals, sizes and tests belong into the pull request. A
  change that no user notices gets no fragment.
- Categories: `New`, `Experimental`, `Changes`, `Fixes` (all under "What's
  new" in the release), `Before you update` (only what a user has to do)
  and `Known limitations`.
- Links are relative to the repository root, as in `CHANGELOG.md`.
- `python3 tools/changelog.py check` (CI) checks the fragments' format and
  that `CHANGELOG.md` has no Unreleased section, and the length of each
  release's section: about 100 words, a warning above 120, an error above
  150. The section is the text of the release page.
- A later pull request may edit or delete a fragment that has not been
  released yet (for a follow-up fix of the same change).

The release pull request runs
`python3 tools/changelog.py build --version X.Y.Z`: it writes
`## X.Y.Z (date)` above the previous release with every fragment's entries
(the most recently added first) and deletes the fragments; `python3 tools/changelog.py preview --version X.Y.Z` shows the
section without writing anything. The rest of a release is in
[docs/building.md](docs/building.md#making-a-release).

## Registries and lists

Lists that most features add to are slices (`&[T]`, not `[T; N]`: two pull
requests that each add an entry would both raise `N` and break the build
together) with one entry per line, a trailing comma and sorted order, so
two additions land at different lines:

- `crates/hub-web/src/variant.rs` (`SECTIONS` and `Features::sections`,
  whose length is `SECTIONS.len()`), `crates/hub-web/src/bundle.rs`
  (`SOURCES`, `modules`), `crates/hub-web/src/lib.rs` (`MODULE_BUDGETS`);
- `crates/hub-core/src/profile.rs` (`ALL`);
- `crates/hub-app/tests/lite_retained.rs` (`BASELINE`);
- `tools/ci-changes.py` (`NO_BUILD`, `RELEASE_INPUTS`) and the Python
  test list of the checks job (`tools/ci/docs.sh`, step `python-tools`);
- `Cargo.toml`'s `members` and `default-members`, and the feature lists
  that change most (`default`, `app`, `lite*` of the firmware crates and
  hub-app).

Do the same for a new list of this kind.

## Merge conflicts

What can still conflict, and how to resolve it:

- **Changelog**: nothing, unless two fragments have the same name: rename
  one.
- **Translation stamps**: only when both pull requests changed the same
  section. Take either side of the stamp, merge the text, then run
  `python3 tools/docs_i18n_check.py --stamp X.ru.md --only '#anchor'` for
  that section if the merged translation covers both changes (else leave
  it stale: CI only warns).
- **Registries and lists**: keep both entries, each at its sorted place.
- **Generated files**: take the base branch's version, then regenerate:
  `Cargo.lock` (any `cargo` command), the API schema
  (`UPDATE_GOLDENS=1 cargo test -p hub-app --features advanced --lib
  tests_api_schema`, then `python3 tools/api_schema.py generate`), the
  board profiles (`cargo run --bin boardc -- gen`), `docs/compatibility.md`
  (`python3 tools/passport.py --docs docs/compatibility.md`), golden
  baselines (the test that owns them, with `UPDATE_GOLDENS=1`).
- **Semantic conflicts** git cannot see: two pull requests that each raise
  the API minor version (`API_VERSION`) or a size or memory baseline. The
  second to merge rebases and raises it again.

A branch from before this layout (an entry under `## Unreleased`, a stamp
of the whole file on line 2 of an `X.ru.md`): take the base branch's
`CHANGELOG.md` (`git checkout origin/main -- CHANGELOG.md`) and move the
entry into `changelog.d/<slug>.md`; for each translation, take the base
branch's side of the stamps, then run `--stamp X.ru.md --only` with the
sections the branch translated.
