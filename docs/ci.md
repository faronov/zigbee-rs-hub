**English** | [Русский](ci.ru.md)

# Continuous integration

Three workflows check the hub: **CI** (`.github/workflows/ci.yml`: host
tests, the Linux daemon, every ESP image), **Hub release**
(`hub-release.yml`: the release, or its dry run) and **Fuzz**
(`fuzz.yml`). The GitHub-hosted runners are shared by every repository of
the account, so a pull request runs only the jobs its changes can affect,
and `main` runs all of them after the merge.

## A pull request

A first job, *Changed paths*, reads what the pull request changes
(`git diff` of its merge commit against the base) and selects the jobs
with `tools/ci-changes.py`. The jobs it leaves out are **skipped, and a
skipped job passes** (a required check, if one is ever configured, counts
it as success).

| Workflow | Job | Runs on a pull request when it changes |
|---|---|---|
| CI | *Documentation, API schema, board registry, Python tools and source rules* | always (no workspace or firmware build: Python, `grep` and the board registry's compiler `tools/boardc`, whose tests read the workflows, build scripts and every image's crate) |
| CI | host Rust jobs (tests, clippy, fmt, Miri, Linux daemon, zdef) | anything but docs, Python tools, its own image's crate, another workflow |
| CI | an ESP image's job | the hub's crates, shared firmware crates (`espapp`, `gateway`, `hub`, `bridge`, `safeboot`, `espupdate`), `boards/`, build scripts, `Cargo.*`, partition tables, `.github/` — or that image's own crate (`firmware/donglem/` builds only zrh-donglem) |
| CI | zrh-s31hub | the crates it links (`S31_INPUTS`: its own workspace) |
| Hub release | dry run | release tooling, manifest goldens and signing, the board registry, firmware build scripts, versions (`firmware/*/Cargo.toml`, `sdkconfig.*`), `keys/` — or the label **`release-dry-run`** |
| Fuzz | smoke | the targets whose code changed: the crates a target names and every crate those link, 20 s each |

The rules **fail open**: a path no rule names runs every job. A rule only
leaves out what a job provably does not read, and
`tools/test_ci_changes.py` checks them against the workflows (every
`tools/` and `firmware/` path a job names must select that job). Docs-only
changes (`docs/`, `*.md`, `CHANGELOG.md`, the changelog fragments
`changelog.d/`) run just the checks job, which also checks the fragments
(`tools/changelog.py check`, [CONTRIBUTING.md](../CONTRIBUTING.md#changelog)).
`api/` (the WebSocket schema the Home Assistant integration reads) runs
the host Rust jobs, which compare it with the code, and the checks job's
`tools/api_schema.py check`.

A new push to a pull request **cancels its runs in progress** (CI, Hub
release, Fuzz). Labels start no run: the label `release-dry-run` is read
on each push, so add it and push, or start the dry run at once with
`gh workflow run hub-release.yml --ref <branch>` (a run started by an
unrelated label would skip every job and hide a failed dry run's checks
on the same commit). To run everything on a branch:
`gh workflow run ci.yml --ref <branch>` (and `hub-release.yml`); any event
but a pull request runs every job.

## main

Every push to `main` runs **every job** of CI and the Hub release dry run,
and is never cancelled (nor is a tag's release, a nightly fuzz run or a
`workflow_dispatch`). A failure there opens the issue *main is failing:
CI* (or *: Hub release*), or comments on the open one, with the failed
jobs; the next green run closes it (`tools/ci-main-report.sh`). Fix `main`
first: a pull request may have skipped the job that fails.

## Image sizes

Each image job writes a size record per image (`tools/size-report.py
--record`: the app image's bytes, its slot, the reserve CI keeps free in
it, the image bytes of every ESP-IDF component and Rust crate) and uploads
it as the artifact `size-<job>`. When a run builds an image, the job
*Firmware size against the base* compares its records with those of the
base commit's run on `main` (the newest `main` run with records when that
run has none) and puts the table in its job summary. For each image it
shows base and head bytes, the change, what is left in the slot and above
the reserve, and the owners that changed most. On a pull request from
this repository it also writes the table as one comment, updated on each
run. A skipped image job leaves its image out.

## Changing the rules

`tools/ci-changes.py` holds them (`CI_RULES`, `S31_INPUTS`,
`RELEASE_INPUTS`, the fuzz crate graph read from the `Cargo.toml`s); its
tests run in the checks job. A new job in `ci.yml` gates itself with
`needs: changes` and `if: needs.changes.outputs.<key> == 'true'`; a new
image needs its key in `IMAGES` and the `changes` job's outputs.

## Runner time

Measured on the jobs of recent runs (median job times; one push to a pull
request):

| Pull request | Before | After |
|---|---:|---:|
| Code in a hub crate (most pull requests) | CI 182 + Hub release 92 + Fuzz 12 = 286 min | CI 183 + Fuzz ~7 = ~190 min |
| Docs only | CI 179 min | ~1.5 min |
| One image's crate (e.g. `firmware/s31hub/`) | CI 182 (+ Hub release 92 with `CHANGELOG.md`) | ~4 min |
| Release tooling or `boards/` | 286 min | 286 min |

Over the last 40 pull requests: 260 → 184 runner-minutes per push (−29%).
Each merge to `main` adds the Hub release dry run (about 92 min) that pull
requests no longer run.
