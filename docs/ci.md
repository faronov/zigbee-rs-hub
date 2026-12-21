**English** | [Русский](ci.ru.md)

# Continuous integration

Three workflows check the hub: **CI** (`.github/workflows/ci.yml`: host
tests, the Linux daemon, every ESP image), **Hub release**
(`hub-release.yml`: the release, or its dry run) and **Fuzz**
(`fuzz.yml`). The GitHub-hosted runners are shared by every repository of
the account (20 at a time), so the checks come in tiers:

| Run | CI | Hub release dry run |
|---|---|---|
| Pull request | the jobs its changes reach; shared code builds the **representative images** only; Linux x86_64 and aarch64 | when it changes the release tooling |
| Pull request with the label **`full-ci`** | every job its changes reach, every image and Linux architecture | with the label **`release-dry-run`** |
| Merge to `main` | every job; a newer merge **cancels** the older run (only the latest commit is checked) | — |
| Nightly (`schedule`, `main`'s latest commit) | every job (00:45 UTC) | the full dry run (02:30 UTC) |
| `workflow_dispatch`, a `hub-v*` tag | every job | every job (a tag: the release) |

## A pull request

A first job, *Changed paths*, reads what the pull request changes
(`git diff` of its merge commit against the base) and selects the jobs
with `tools/ci-changes.py`. The jobs it leaves out are **skipped, and a
skipped job passes** (a required check, if one is ever configured, counts
it as success).

| Workflow | Job | Runs on a pull request when it changes |
|---|---|---|
| CI | *Documentation, API schema, board registry, Python tools and source rules* | always (no workspace or firmware build: Python, `grep` and the board registry's compiler `tools/boardc`, whose tests read the workflows, the jobs' scripts, build scripts and every image's crate) |
| CI | host Rust jobs (tests, clippy, fmt, Miri, Linux daemon, zdef) | anything but docs, Python tools, its own image's crate, another workflow |
| CI | an ESP image's job | its own crate or script (`firmware/donglem/` builds only zrh-donglem, `tools/ci/pr2.sh` only zrh-pr2), a file its job names (its `sdkconfig`, its manifest golden, a tool it runs); shared code (the hub's crates, shared firmware crates, `Cargo.*`, a path no rule names) builds the representative images only: **tbr** (S3, ZRHP, PSRAM), **gw03** (lite, EZSP, the tightest flash: the size gate), **gw90** (lite, ZNP, 16 MB), **mp10** (ZNP on the S3 with CH390 Ethernet) |
| CI | zrh-s31hub | its own paths (`firmware/s31hub/`, its script); the shared crates it links (`S31_INPUTS`) build it on `main` and with `full-ci` |
| CI | linux-cross | aarch64 with the host Rust jobs; armv7, MIPS and MIPSel (QEMU) on `main`, nightly, `workflow_dispatch` and with `full-ci` |
| Hub release | dry run | the release tooling proper: `hub-release.yml`, `tools/release-images.py`, `release-notes.py`, `release-gates.py`, `sign-manifest.py`, `manifest-golden.py`, `make-otadata.py`, `flasher_site.py`, the passport, `tools/golden/`, `keys/`, `boards/`, `firmware/linux/Dockerfile` — or the label **`release-dry-run`**. Not the images' inputs (versions, `sdkconfig.*`, `Cargo.lock`, partition tables, build scripts): the image jobs build those and run `release-images.py`'s dry run per board |
| Fuzz | smoke | the targets whose code changed: the crates a target names and every crate those link, 20 s each |

The rules **fail open**: a path no rule names runs every job. A rule only
leaves out what a job provably does not read, and
`tools/test_ci_changes.py` checks them against the workflows (every
`tools/` and `firmware/` path a job or its script names must select that
job, and on a pull request still does when the job's text names it).
The CI definition itself (`ci.yml`, `.github/actions/`, `tools/ci/lib.sh`)
runs every job, as `full-ci` does. Docs-only changes (`docs/`, `*.md`, `CHANGELOG.md`, the changelog
fragments `changelog.d/`) run just the checks job, which also checks the
fragments (`tools/changelog.py check`, [CONTRIBUTING.md](../CONTRIBUTING.md#changelog)).
`api/` (the WebSocket schema the Home Assistant integration reads) runs
the host Rust jobs, which compare it with the code, and the checks job's
`tools/api_schema.py check`.

A new push to a pull request **cancels its runs in progress** (CI, Hub
release, Fuzz). The labels `full-ci` and `release-dry-run` are read on
each push; adding one also starts its run at once (the *Labels* workflow,
`.github/workflows/labels.yml`, runs `gh workflow run ci.yml` or
`hub-release.yml` on the pull request's branch: a `workflow_dispatch`,
which runs every job). CI and Hub release have no `labeled` trigger
themselves: a run started by an unrelated label would skip every job and
hide failed checks on the same commit. Use `full-ci` for a change whose
reach the rules cannot see (a crate one non-representative board depends
on, a toolchain or ESP-IDF setting). By hand, on any branch:
`gh workflow run ci.yml --ref <branch>` (and `hub-release.yml`).

## Before pushing: `tools/precheck`

A pull request's image jobs take an hour or more on the shared runners.
Run the same jobs on your machine first, push when they pass, and paste
the summary it prints into the pull request's description:

```sh
tools/precheck            # the jobs CI would run for HEAD against origin/main
tools/precheck --quick    # the host jobs only (minutes), while you work
```

It takes the changed files (`git diff` of the commit against its merge
base with `origin/main`, `--base`), selects the jobs with
`tools/ci-changes.py` as CI's *Changed paths* job does, and runs each
job's script, [`tools/ci/<job>.sh`](#the-jobs-scripts), step by step:
the commands CI runs, with the toolchain `ci.yml` installs for the job
(stable Rust, Miri's pinned nightly, Xtensa Rust of the pinned version,
zrh-s31hub's own nightly), and with CI's pull request selection: shared
code builds the representative images (`--full-ci`: all, as the label).
`main` still runs every job after the merge.

| Option | |
|---|---|
| `--quick` | the host jobs without the slow ones (zrhp-skew, lite-retained, linux, linux-cross, zdef-nostd, zdefc-wasm): no image |
| `--miri` | Miri too (left out by default: slow) |
| `--jobs a,b` / `--skip a,b` / `--no-esp` | these jobs whatever changed / not these / no image job |
| `--full-ci` | every image and Linux architecture the changes reach (CI's label `full-ci`) |
| `--pr N` | a pull request's head (fetched) instead of `HEAD` |
| `--dry-run` | the changed files, the selection and what would run |
| `--retries N` | run a failed step again (default once; a step that then passes is reported as flaky) |
| `--summary FILE` | the summary also to a file |
| `--status`, `--clean [JOB...]` | the cache's lanes and sizes; remove build trees |

What it does not run: the Hub release dry run and fuzzing (the summary
says whether CI runs them), the size comparison job and main's report. A
step that needs what this machine lacks reports itself **skipped here**
(exit status 77): Linux (the QEMU smoke tests, the MIPS start and stop),
Docker (the container image), zig and cargo-zigbuild (the static musl
binaries). In CI the same step fails without its tool. `tools/precheck`
downloads the pinned wasmtime itself; a missing Rust target or component
skips its job with the `rustup` command that adds it.

**Where it builds.** It checks the commit, not the working tree
(uncommitted changes are not checked: it says so). The commit is checked
out into worktrees at fixed paths under `.precheck-target/` next to the
main clone (`PRECHECK_HOME`): `host/` for the host jobs, one per image
job (`donglem/`, `lite/`, ...), each with its cargo target directories,
reused by every run from any worktree of the clone; a fixed path keeps an
image's bytes comparable between runs. ESP-IDF is installed once for all
of them (`embuild/`, zrh-s31hub's in `embuild-s31/`). Rust builds go
through sccache when it is installed (`sccache/`), ESP-IDF's C through
ccache. Cargo runs with a home of its own (`cargo-home/`, with
`~/.cargo`'s configuration linked in), so another cargo on the machine
that holds `~/.cargo`'s package cache lock (a long `cargo update`) does
not stall it (`--shared-cargo-home`: use `~/.cargo`).

**Locks.** One image job at a time on the machine (`esp.lock`, shared
by every precheck, whoever runs it); a lane's worktree is locked while a
job runs in it. The host jobs run next to the image jobs. Each step
prints its wall time; the logs are in `.precheck-target/runs/<time>-<commit>/`.

**Disk.** An image lane holds 5 to 30 GB. Before an image job it needs
`--min-free-gb` (30) free and first removes the build trees of the image
lanes used least recently; `--clean` removes them on request.

**The summary** (markdown, also in the run's directory): each job's
result, time and the steps skipped here; the images built, with each
image's headroom in its slot and above its reserve, against the merge
base (the size comparison job's table); the web UI's tightest budgets
(hub-web's `every_variant_fits_its_budgets`). The base is this machine's
build of the merge base when a run built it (`size-records/`: the same
host, toolchain and checkout path, so the change is exact), else CI's
size records of it (`gh run download`). An image built here is close to
CI's but not byte for byte (another host's ESP-IDF build, the local
Xtensa Rust): the same code measured +544 B (zrh-gw03) and +48 B
(zrh-s3-mg21) against CI's records. CI's size gates stay the authority.

## main

Every merge to `main` runs **every job** of CI. Only the latest commit is
checked: a newer merge cancels the run in progress of an older one (a
pending one is replaced). A tag's release, the nightly runs and a
`workflow_dispatch` are never cancelled. The nightly runs every CI job
(00:45 UTC) and the Hub release dry run (02:30 UTC; no longer after each
merge: the image jobs build every image and run its release dry run) on
`main`'s latest commit. Before tagging a commit the nightly has not
built, run the dry run on it: `gh workflow run hub-release.yml --ref main`.

A failed run on `main` (a merge's or the nightly's) opens the issue *main
is failing: CI* (or *: Hub release*, from the nightly dry run), or
comments on the open one, with the failed jobs and the commits since the
last green run of that workflow (a compare link: a cancelled run may have
been the one that broke it); the next green run closes it
(`tools/ci-main-report.sh`). A cancelled run reports nothing and closes
nothing. Fix `main` first: a pull request may have skipped the job or the
image that fails.

## Image sizes

Each image job writes a size record per image (`tools/size-report.py
--record`: the app image's bytes, its slot, the reserve CI keeps free in
it, the image bytes of every ESP-IDF component and Rust crate) and uploads
it as the artifact `size-<job>`. When a run builds an image, the job
*Firmware size against the base* compares its records with those of the
base commit's run on `main` (the newest `main` run with records when that
run has none, or was cancelled; a merge's or the nightly's) and puts the
table in its job summary. For each image it
shows base and head bytes, the change, what is left in the slot and above
the reserve, and the owners that changed most. On a pull request from
this repository it also writes the table as one comment, updated on each
run. An image this run did not build (a skipped job: a pull request's
representative set) is listed as *(not built)* with the base's bytes.

## Changing the rules

`tools/ci-changes.py` holds them (`CI_RULES`, `S31_INPUTS`,
`REPRESENTATIVE`, `FULL_INPUTS`, `RELEASE_INPUTS`, the fuzz crate graph
read from the `Cargo.toml`s); its tests run in the checks job. On a pull
request, a file whose rule builds every image builds `REPRESENTATIVE` plus
each image job whose `ci.yml` text or script names the file, or its
directory as such (`working-directory: firmware/hub`). A new job in `ci.yml` gates itself with
`needs: changes` and `if: needs.changes.outputs.<key> == 'true'`; a new
image needs its key in `IMAGES` and the `changes` job's outputs. A job's
script (`tools/ci/<job>.sh`) selects its own job; `tools/ci/lib.sh`
selects them all.

## The jobs' scripts

`ci.yml` keeps what sets a runner up (checkout, toolchains, caches,
artifacts); every command a job runs is in its script,
`tools/ci/<job>.sh`, one `step_<name>` function per step, and `ci.yml`
runs it as `tools/ci/<job>.sh <name>`. `tools/precheck` runs the same
functions, so the local check and CI cannot drift apart:
`tools/test_precheck.py` checks that `ci.yml` runs every step of a
script once, in the script's order, and no command outside them.

```sh
tools/ci/donglem.sh --list      # its steps in order
tools/ci/donglem.sh app-image   # one step, as CI runs it
```

A step runs from the repository's root in a process of its own with
`bash -e` (as a GitHub run step: no `pipefail`), on Linux in CI and on
macOS's bash 3.2 too: no GNU-only options (`fsize`, not `stat -c`). The
helpers in `tools/ci/lib.sh`: `need_cmd`, `need_linux`, `need_esptool`
(a missing tool fails in CI, skips locally) and `skip_step` (a step that
does not apply to this matrix entry). To add a step, add its function to
the script and a `run: tools/ci/<job>.sh <name>` step at the same place in
`ci.yml`.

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

The representative images (job times of a recent full run on warm caches):

| Run | Before | After |
|---|---:|---:|
| Code in a shared crate (+ `Cargo.lock`) | CI 31 jobs, ~225 min + Hub release dry run 9 jobs, ~92 min | CI 20 jobs, ~140 min (no zrh-lite 19, zrh-pr2 13, zrh-donglem 10, zbbp 7, teth 7, s3mg21 6, slzb06 5, s31hub 3, armv7/MIPS 14) |
| Each merge to `main` | CI ~225 min + Hub release ~92 min, every merge run to the end | CI ~225 min, the older merge's run cancelled; Hub release once a night |
