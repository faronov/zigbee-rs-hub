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
| CI | linux-cross | aarch64 with the host Rust jobs; armv6 (QEMU ARM1176), armv7, MIPS and MIPSel on `main`, nightly, `workflow_dispatch` and with `full-ci` |
| Hub release | dry run | the release tooling proper: `hub-release.yml`, `tools/release-group.sh`, `release-inputs.py`, `release-images.py`, `release-notes.py`, `release-gates.py`, `sign-manifest.py`, `manifest-golden.py`, `make-otadata.py`, `flasher_site.py`, the passport, `tools/golden/`, `keys/`, `boards/`, `firmware/linux/Dockerfile` — or the label **`release-dry-run`**. Not the images' inputs (versions, `sdkconfig.*`, `Cargo.lock`, partition tables, build scripts): the image jobs build those and run `release-images.py`'s dry run per board |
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

### The release's build jobs

`hub-release.yml` builds the images side by side, one job per group of
images (*Images …*), on GitHub's runners:

1. *Tag and version* checks the tag, the versions and the board registry's
   generated files, before anything is built.
2. *Images GROUP* runs `tools/release-group.sh GROUP` in a fresh checkout,
   checks its ELFs for S32C1I, and hands the files the packaging takes
   (ELFs, bootloaders, sdkconfigs) to the next job with their SHA-256
   (`tools/release-inputs.py pack`). The digest over that list is the job's
   output, so it reaches the next job apart from the files.
3. *Release images, gates and notes* starts only when every group was
   built. `release-inputs.py collect` fails unless every group is there,
   complete, of this commit and with the SHA-256 recorded where it was
   built; then `tools/release-images.py` packages them, as before.
4. *Release set* checks that these files and the Linux binaries are the ones
   their jobs recorded, and puts them into one manifest. The SHA-256 of the
   final `SHA256SUMS` is its output.
5. *Sign*, the container image's push and *Publish* compare the set they
   downloaded with that value (`tools/check-release-set.sh`) and stop when it
   is missing or differs: *Sign* before the step that has the release key
   ([release-signing.md](release-signing.md#the-protected-signing-step)), the
   other two before the signature's files join the set. A dry run, which has
   none of these jobs, tries the check with the right, an empty and a wrong
   value.

The split changes no file: built with 0.7.5's commit and times, the jobs
gave the published release's 94 images, binaries and other build products
byte for byte; one job had built them one after another. For that, rs-matter's build time
(in zrh-pr2-matter and the Linux binaries) is the commit's time now
(`SOURCE_DATE_EPOCH`), as every other time in the images already was.

| | One job (0.7.5's release) | A job per group |
|---|---:|---:|
| Building and packaging the images | 76 min (108 in its dry run) | 14 min: checks 1, the slowest group 10, packaging 3 |
| Runner time of the whole run | 101 min | 140 min |

Fifteen image jobs and six Linux ones share the account's 20 runners.
The release requires x86_64, aarch64, armv6 and armv7; MIPS is best effort.
The container still uses only x86_64, aarch64 and armv7.

A new image goes into a group in `tools/release-inputs.py` (`GROUPS`), with
its build in `tools/release-group.sh`; `tools/test_release_inputs.py`,
always run, fails for an image of the registry that no group builds.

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

Two limits keep the images for 4 MB flash from filling up unnoticed:

- **Growth.** The job is red when a pull request adds more than 4 KiB to one
  of them. Make the change smaller, or say in the pull request what it is
  worth and add the label **`size-ok`**: the job then runs again (*Labels*
  workflow) and passes. It gives no verdict without size records of the base
  commit itself.
- **Room.** `tbr-hub-4mb` and `tbr-hub-4mb-opi` keep 32 KiB of their slot
  free, as the other images with a reserve do: with less, their own job
  fails. The table begins with a warning when one of them has less than
  48 KiB left (`--warn-below`).

## Changing the rules

`tools/ci-changes.py` holds them (`CI_RULES`, `S31_INPUTS`,
`REPRESENTATIVE`, `FULL_INPUTS`, `RELEASE_INPUTS`, the fuzz crate graph
read from the `Cargo.toml`s); its tests run in the checks job. On a pull
request, a file whose rule builds every image builds `REPRESENTATIVE` plus
each image job whose `ci.yml` text or script names the file, or its
directory as such (`working-directory: firmware/hub`). A new job in `ci.yml` gates itself with
`needs: changes` and `if: needs.changes.outputs.<key> == 'true'`; a new
image needs its key in `IMAGES` and the `changes` job's outputs, its id
in that job's runner loop, `runs-on: ${{ fromJSON(needs.changes.outputs.build-runners).<job> }}`,
a checkout with `clean: false` and `.github/actions/self-hosted` after
it and as its last step (`mode: save`, `if: always()`;
`tools/test_ci_changes.py` checks them). A job's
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

## The self-hosted build host

The ESP image jobs (`firmware`, `pr2`, `donglem`, `slzb06`, `lite`, `zbbp`,
`gw90`, `gw03`, `s3mg21`, `mp10`, `teth`, `s31hub`) run on a self-hosted
Linux host for **trusted runs only**: a push, the nightly,
`workflow_dispatch`, and a pull request from a branch of this repository
(not Dependabot's). A fork's pull request (this repository is public) and
every other job stay on GitHub's runners: the host Rust jobs, the Linux
daemon's (Docker, QEMU, static musl), the whole Hub release workflow (its
artifacts are signed) and Fuzz. The *Changed paths* job decides, per job
(its `build-runners` output: `["self-hosted","zrh-build"]` or
`ubuntu-latest` for each image job).

**Kill switch.** The repository variable `ZRH_SELF_HOSTED`: anything but
`off` uses the host; `off` sends the image jobs back to `ubuntu-latest`
(the host is down, its runners are offline):

```sh
gh variable set ZRH_SELF_HOSTED --body off -R faronov/zigbee-rs-hub   # GitHub's runners
gh variable set ZRH_SELF_HOSTED --body on  -R faronov/zigbee-rs-hub   # the host again
```

A run reads it when it starts; re-run a run whose jobs wait for an offline
runner after switching it off. The variable `ZRH_GITHUB_HOSTED_JOBS` keeps
some image jobs on GitHub's runners while the host is on (job ids,
comma-separated, e.g. `firmware,lite`: the jobs whose serial final link
the host's older CPU makes longest, see *Speed* below).

**The host.** `alexx@192.168.11.86` (Ubuntu 24.04, 24 threads, 62 GB):
three runners, `alexx-pc-1` to `-3`, labels `self-hosted, Linux, X64,
zrh-build`, systemd `--user` services `gh-runner@1..3` (lingering on) in
`~/gh-runners/zrh-N`, with `ZRH_CI_CACHE=~/ci-cache`. No sudo and no
Docker: a job needs nothing from the system but what Ubuntu's
`build-essential cmake ccache jq python3-venv pip pkg-config curl unzip
zstd git` give. The host also runs the hardware lab: no job touches
`~/hwlab` or a serial device.

**What a job keeps there** (`.github/actions/self-hosted`, its first and
last steps; nothing on a GitHub-hosted runner). Each runner has its own
directory, `$ZRH_CI_CACHE/<runner>/` (one job at a time per runner):

| | |
|---|---|
| `home/` | the job's `HOME`: rustup and cargo (stable, Xtensa Rust from espup, the S31's nightly, ldproxy, the crate registry), never the host user's own |
| `embuild/`, `embuild-s31/` | ESP-IDF v5.5 and v6.1 with their tools, linked as the workspace's `.embuild` and `firmware/s31hub/.embuild` |
| `venv/`, `shims/` | pip's environment (PEP 668: no system pip); `pip` from it, its scripts (esptool) last on `PATH` (ESP-IDF refuses to make its own environment from a venv's python) |
| `jobs/<job>/` | the job's build trees (`target*`, `firmware/*/target`) between its runs: moved into the workspace by the setup step, out again by the last step (`if: always()`) |

and `$ZRH_CI_CACHE/ccache` is shared by the runners (ESP-IDF's C in every
image job). The checkout keeps the workspace (`clean: false`), so a file
the commit did not change keeps its time and cargo rebuilds only what
changed; the setup step removes everything else (`git clean -ffdx`). A job
killed before its last step loses its build trees (the next run there
builds from scratch). GitHub's caches (`actions/cache`: the toolchain,
ESP-IDF, crate sources, the S31's build tree) are used on GitHub's runners
only.

**Pruning.** `zrh-ci-prune.timer` (hourly, `--user`) runs
`~/gh-runners/prune.sh`: build trees unused for 14 days go, then the least
recently used ones until the cache is under 200 GB
(`ZRH_CI_CACHE_DAYS`, `ZRH_CI_CACHE_MAX_GB`; a runner's set of the twelve
jobs' trees is about 50 GB, its ESP-IDF and home about 13 GB); ccache
keeps itself under 20 GB. A tree a job is restoring or saving is
skipped (its lock).

**Setting it up again** (from a checkout on a machine with `ssh` to the
host and `gh` with admin rights on the repository;
`.github/actions/self-hosted/host/`):

```sh
.github/actions/self-hosted/host/host-setup.sh install          # runner unit, prune script and timer
.github/actions/self-hosted/host/host-setup.sh register 1 2 3   # (re-)register alexx-pc-1..3 (a token each from gh)
.github/actions/self-hosted/host/host-setup.sh status           # runners, timer, cache sizes
```

`register` unpacks the runner (`~/gh-runners/dl/r.tgz`, else the latest
release) into `~/gh-runners/zrh-N`, runs `config.sh --unattended --replace
--name alexx-pc-N --labels zrh-build` with a registration token
(`gh api -X POST repos/faronov/zigbee-rs-hub/actions/runners/registration-token`)
and starts `gh-runner@N`. To remove one: `systemctl --user disable --now
gh-runner@N`, then `./config.sh remove --token <a removal token>` in its
directory (`gh api -X POST .../actions/runners/remove-token`) or delete it
under the repository's *Settings → Actions → Runners*. Deleting
`~/ci-cache/<runner>` resets that runner's caches.

**Speed.** Measured on #398 (the same commit twice; GitHub's: a
recent `main` run with its caches). *Cold*: the first job of each runner
installed rustup, Xtensa Rust and ESP-IDF, every job built from nothing;
*warm*: the re-run, each job on the runner that kept its trees but zbbp
(another runner: ESP-IDF and ccache warm, its trees not):

| Job | GitHub's runner | Host, cold | Host, warm |
|---|---:|---:|---:|
| `firmware` (tbr) | 40 min | 94 | 64 |
| `lite` | 19 | 57 | 33 |
| `donglem` | 10–12 | 30 | 22 |
| `pr2` | 13–14 | 34 | 16 |
| `zbbp` | 7 | 36 | 18 (trees on another runner) |
| `slzb06` | 5 | 17 | 11 |
| `s3mg21` | 6 | 15 | 6.4 |
| `mp10` | 7 | 15 | 5.6 |
| `teth` | 7 | 30 | 5.2 |
| `gw90` | 7 | 12 | 5.0 |
| `s31hub` | 3 | 19 | 4.8 |
| `gw03` | 8 | 13 | 4.6 |

The images are byte for byte those of GitHub's runners (the size
comparison: 0 B for every image). The host's CPU (Xeon E5-2697 v2,
2013) compiles about half as fast per thread: a job that builds one image
from kept trees is as fast as or faster than on GitHub's runner; one that
builds several variants of an image in one target directory (`firmware`,
`lite`, `donglem`, `pr2`, `slzb06`: each variant rebuilds the hub's crates
and links serially) stays slower. During those serial links most of the
24 threads are idle (load about 4): more runners would add throughput, not
speed. The twelve jobs of a full run take about 75 min on the three
runners warm (GitHub's: about 40 min once they start, after the queue).
`ZRH_GITHUB_HOSTED_JOBS=firmware,lite` keeps the two longest on GitHub's
runners.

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
