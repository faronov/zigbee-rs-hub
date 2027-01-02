#!/usr/bin/env python3
"""Which CI jobs a pull request needs (docs/ci.md): its changed files against
the rules below, for ci.yml, hub-release.yml and fuzz.yml.

    tools/ci-changes.py ci      [--event E] [--labels L,M] [--files F...]   # rust=true, tbr=false, ..., full=false
    tools/ci-changes.py release [--event E] [--labels L,M] [--files F...]
    tools/ci-changes.py fuzz    [--event E] [--files F...]   # targets=ash_frame zcl_frame ...

Prints `key=value` lines (for $GITHUB_OUTPUT) and, on stderr, the file that
selected each job. Only a pull request is selected from: any other event
(a push to main, a tag, the nightly, workflow_dispatch) runs everything.

On a pull request, a file that would build every ESP image (shared code: a
crate, a workspace manifest, a path no rule names) builds the
REPRESENTATIVE images only, plus each image job that names the file (or its
directory) in ci.yml or its script; the label `full-ci`, or a change to the
CI definition itself (FULL_INPUTS), builds them all (`full=true`, which also
runs the QEMU Linux builds). main, the nightly and workflow_dispatch always
run everything.

Without --files the changed files are `git diff HEAD^1 HEAD` of the pull
request's merge commit (the checkout of a pull_request run, fetch-depth 2):
what the pull request changes on its base as it is now.

The rules fail open: a path no rule names runs every job. A rule names only
what a job provably does not read; tools/test_ci_changes.py checks them
against the workflows (every tools/ and firmware/ path a job names selects
that job).
"""

from __future__ import annotations

import argparse
import fnmatch
import re
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

# ci.yml: the host Rust jobs (one key) and each ESP image's job.
RUST = "rust"
IMAGES = ("tbr", "pr2", "donglem", "slzb06", "lite", "zbbp", "gw90", "gw03", "s3mg21", "mp10", "teth")
S31 = "s31hub"
CI_KEYS = (RUST, *IMAGES, S31)
ALL = frozenset((RUST, *IMAGES))
IMAGES_SET = frozenset(IMAGES)

# A pull request whose shared code would build every image builds these
# (docs/ci.md, "A pull request"): the Thread Border Router board (S3, ZRHP,
# PSRAM), zrh-gw03 (lite, EZSP, the tightest flash: the size gate), zrh-gw90
# (lite, ZNP, 16 MB), zrh-mp10 (ZNP on the S3 with CH390 Ethernet).
REPRESENTATIVE = frozenset({"tbr", "gw03", "gw90", "mp10"})
# The label that runs every job on a pull request, as on main.
FULL_LABEL = "full-ci"
# The CI definition itself: a pull request that changes it runs every job.
FULL_INPUTS = (".github/workflows/ci.yml", ".github/actions/**", "tools/ci/lib.sh")
# zrh-s31hub's own paths: on a pull request its job runs for these (and for a
# path its job names); the shared crates of S31_INPUTS leave it to main.
S31_OWN = ("firmware/s31hub/**", "tools/check-s31-placement.py", "tools/ci/s31hub.sh")
# linux-cross's architectures on a pull request without `full`
# (ci.yml's matrix excludes the others: armv6, armv7 and MIPS under QEMU).
PR_LINUX_CROSS = ("aarch64",)

# No job builds or reads these (the always-run checks job reads the docs).
# One pattern per line (here and below): parallel pull requests that add
# entries merge without conflicts.
NO_BUILD = (
    "docs/**",
    "research/**",
    "*.md",
    "LICENSE-*",
    ".gitignore",
    ".github/ISSUE_TEMPLATE/**",
    # Their own workflows (hub-release.yml, fuzz.yml) and the fuzz workspace.
    ".github/workflows/hub-release.yml",
    ".github/workflows/fuzz.yml",
    ".github/workflows/labels.yml",
    "fuzz/**",
    # Python tools and tests the always-run checks job runs; no build reads them.
    "tools/test_*.py",
    "tools/flow/**",
    "tools/docs_i18n_check.py",
    "tools/api_schema.py",
    "tools/passport.py",
    "tools/passport-evidence.json",
    "tools/screenshots.py",
    "tools/release-notes.py",
    "tools/release-gates.py",
    "tools/sign-manifest.py",
    "tools/flasher_site.py",
    "tools/ci-changes.py",
    "tools/ci-main-report.sh",
    "tools/changelog.py",
    # The local pre-push check (docs/ci.md): no CI job runs it.
    "tools/precheck",
    # The board registry's compiler: its tests and checks run in the always-run job.
    "tools/boardc/src/**",
    "tools/boardc/tests/**",
)

# The jobs' scripts (tools/ci/<job>.sh, what their steps run): each selects
# its own job; tools/ci/lib.sh, which every one sources, selects them all.
HOST_JOBS = (
    "host",
    "hub-app-ezsp",
    "hub-app-znp",
    "hub-devices",
    "linux",
    "linux-cross",
    "miri",
    "zdef",
    "zdef-nostd",
    "zdefc-wasm",
    "zrhp-skew",
)
IMAGE_JOBS = {"firmware": "tbr", **{k: k for k in IMAGES if k != "tbr"}}

# First match wins; a path no rule matches selects every job (ALL).
CI_RULES: tuple[tuple[tuple[str, ...], frozenset[str]], ...] = (
    # The 4 MB images' short calls (docs/short-calls.md); the job runs their test with ESP-IDF's assembler.
    (("tools/short_calls.py", "tools/short-calls-ldproxy", "tools/cargo-4mb.sh", "tools/test_short_calls.py"), frozenset({"tbr"})),
    (NO_BUILD, frozenset()),
    # The always-run jobs' scripts (docs, lite-retained) and zrh-s31hub's (S31_INPUTS).
    (("tools/ci/docs.sh", "tools/ci/lite-retained.sh", "tools/ci/s31hub.sh"), frozenset()),
    (tuple(f"tools/ci/{j}.sh" for j in HOST_JOBS), frozenset({RUST})),
    *(((f"tools/ci/{j}.sh",), frozenset({k})) for j, k in IMAGE_JOBS.items()),
    # zrh-s31hub: a workspace of its own (S31_INPUTS selects its job).
    (("firmware/s31hub/**", "tools/check-s31-placement.py"), frozenset()),
    # hub-core's tests read the partition tables (crates/hub-core/src/layout.rs).
    (("firmware/**/*.csv",), ALL),
    # A member's manifest is the workspace's: every cargo command reads it.
    (("*Cargo.toml",), ALL),
    # The Linux daemon and the host-only crates and tools: no ESP image links them.
    (("firmware/linux/**", "crates/hub-host/**", "crates/hub-zigate/**", "crates/zdefc-wasm/**", "tools/hubctl/**",
      "tools/zrhp-skew/**", "tools/zdef-size/**", "tools/firmware-clippy/**",
      "tools/build-linux.sh", "tools/ci-retry-registry.sh", "api/**"), frozenset({RUST})),
    # One image's own crate (its sdkconfig, sources, build script).
    (("firmware/donglem/**",), frozenset({"donglem"})),
    (("firmware/slzb06/**",), frozenset({"slzb06"})),
    # The lite edition's settings: in the sdkconfig list of every lite image's
    # crate (tools/test_ci_changes.py checks each job against its crates' lists).
    (("firmware/lite/sdkconfig.defaults",), frozenset({"lite", "gw03", "gw90", "teth", "zbbp"})),
    # zrh-gw03's job builds with firmware/lite's files too; the lite job also
    # builds zrh-tipoe.
    (("firmware/lite/**", "firmware/lite-znp/**"), frozenset({"lite", "gw03"})),
    (("firmware/tipoe/**",), frozenset({"lite"})),
    (("firmware/zbbp/**",), frozenset({"zbbp"})),
    # zrh-teth's job uses zrh-gw90's partition table.
    (("firmware/gw90/**",), frozenset({"gw90", "teth"})),
    (("firmware/gw03/**",), frozenset({"gw03"})),
    (("firmware/s3mg21/**",), frozenset({"s3mg21"})),
    # zrh-s3-mg21-usj: the s3mg21 job builds it too.
    (("firmware/s3mg21-usj/**",), frozenset({"s3mg21"})),
    (("firmware/mp10/**",), frozenset({"mp10"})),
    # The Wi-Fi driver's timer guard: linked into every image (firmware/espapp's and firmware/gateway's
    # extra component; zrh-s31hub through S31_INPUTS), its check run by every image job's stack step.
    (("firmware/components/wifi_timer_guard/**", "tools/check-wifi-timer-guard.py"), frozenset(IMAGES)),
    # The ESP32's IRAM as a second heap and its scan: the images that have it.
    (("firmware/components/iram_heap/**", "firmware/gateway/sdkconfig.iram-heap", "tools/check-iram-heap.py", "tools/check-iram-heap-image.sh",
      "tools/iram-heap-c.txt"), frozenset({"gw03", "gw90", "lite", "slzb06"})),
    # The modem reset at the start of the ESP32-S31, in no other image (S31_INPUTS selects its job).
    (("firmware/components/modem_reset/**",), frozenset()),
    # The CH390 driver: zrh-mp10's, and a dependency of every S3 updater (firmware/safeboot's S3 builds: the
    # Thread BR board's, the ZBBridge-PR2's, the S3-MG21's, the Dongle-MP10's).
    (("firmware/ch390/**", "firmware/components/**"), frozenset({"tbr", "pr2", "s3mg21", "mp10"})),
    (("firmware/teth/**",), frozenset({"teth"})),
)

# zrh-s31hub (its own workspace and Cargo.lock): what it is built from, the
# path crates of `cargo metadata` in firmware/s31hub (hub-app's examples
# embed zdefc's goldens, hub-update's build reads keys/).
S31_INPUTS = (
    "firmware/s31hub/**", "firmware/espapp/**", "firmware/espupdate/**", "firmware/components/wifi_timer_guard/**",
    "firmware/components/modem_reset/**", "tools/check-wifi-timer-guard.py",
    *(f"crates/{c}/**" for c in ("hub-app", "hub-coord", "hub-core", "hub-devices", "hub-ezsp",
                                 "hub-ncp", "hub-store", "hub-update", "hub-vecmap", "hub-web",
                                 "zdef", "zdefc")),
    "keys/**", "Cargo.toml", "tools/make-app-image.sh", "tools/make-partition-table.sh",
    "tools/ci-retry-download.sh", "tools/check-s31-placement.py", ".github/workflows/ci.yml",
    ".github/actions/**", "tools/ci/s31hub.sh", "tools/ci/lib.sh",
)

# hub-release.yml's dry run on a pull request: the release tooling proper
# (assembly, notes, gates, signing, the manifest's goldens and keys, the board
# registry the manifest is made from, the web flasher's and the container's
# inputs). Not the images' inputs (versions, sdkconfig, Cargo.lock, partition
# tables, build scripts): ci.yml's image jobs build every image a pull request
# changes and run release-images.py's dry run and manifest golden per board.
# main runs the dry run nightly (docs/ci.md).
RELEASE_LABEL = "release-dry-run"
RELEASE_INPUTS = (
    ".github/workflows/hub-release.yml",
    "boards/**",
    "keys/**",
    "tools/check-release-set.sh",
    "tools/release-group.sh",
    "tools/release-images.py",
    "tools/release-inputs.py",
    "tools/release-notes.py",
    "tools/release-gates.py",
    "tools/passport.py",
    "tools/passport-evidence.json",
    "tools/flasher_site.py",
    "tools/test_release_*.py",
    "tools/make-otadata.py",
    "tools/sign-manifest.py",
    "tools/test_sign_manifest.py",
    "tools/manifest-golden.py",
    "tools/golden/**",
    "firmware/linux/Dockerfile",
)
# Not in any release (docs/esp32-s31.md).
RELEASE_EXCLUDE = ("firmware/s31hub/**",)

# fuzz.yml: a pull request's smoke run fuzzes the targets whose code it changes.
FUZZ = ROOT / "fuzz"
FUZZ_ALL = ("fuzz/Cargo.toml", "fuzz/Cargo.lock", "fuzz/src/lib.rs", ".github/workflows/fuzz.yml",
            "Cargo.toml", "Cargo.lock")
FUZZ_NONE = ("*.md", "fuzz/status.py", "fuzz/examples/**")
# The parts of a crate the fuzz targets link (not its tests, benches or docs).
CRATE_CODE = ("src/**", "Cargo.toml", "build.rs")


def match(path: str, patterns) -> str | None:
    for p in patterns:
        if fnmatch.fnmatchcase(path, p) or (p.endswith("/**") and path.startswith(p[:-2])):
            return p
    return None


def ci_keys(path: str) -> frozenset[str]:
    keys = ALL
    for patterns, selected in CI_RULES:
        if match(path, patterns):
            keys = selected
            break
    if match(path, S31_INPUTS) and not match(path, NO_BUILD):
        keys = keys | {S31}
    return keys


def image_jobs(root: Path = ROOT) -> dict[str, str]:
    """Each image key (IMAGES, S31) -> its ci.yml job's text with the tools/ci scripts its steps run."""
    text = (root / ".github/workflows/ci.yml").read_text().split("\njobs:\n", 1)[1]
    out: dict[str, str] = {}
    for part in re.split(r"\n(?=  [a-z0-9-]+:\n)", "\n" + text):
        gate = re.search(r"if: needs\.changes\.outputs\.([a-z0-9]+) == 'true'", part)
        if not gate or gate.group(1) not in (*IMAGES, S31):
            continue
        for script in sorted(set(re.findall(r"\btools/ci/[a-z0-9-]+\.sh\b", part))):
            if (root / script).is_file():
                part += "\n" + (root / script).read_text()
        out[gate.group(1)] = out.get(gate.group(1), "") + part
    return out


_IMAGE_JOBS: dict[str, str] | None = None


def named_by(path: str) -> frozenset[str]:
    """The image jobs whose ci.yml text or script names `path`, or one of its directories as such
    (`working-directory: firmware/hub`, not a file under it): tools/ and firmware/ paths only."""
    global _IMAGE_JOBS
    if not path.startswith(("tools/", "firmware/")):
        return frozenset()
    if _IMAGE_JOBS is None:
        _IMAGE_JOBS = image_jobs()
    parts = path.split("/")
    refs = ["/".join(parts[:i]) for i in range(len(parts), 1, -1)]
    pattern = re.compile(r"(?<![A-Za-z0-9_.-])(?:" + "|".join(map(re.escape, refs)) + r")/?(?![A-Za-z0-9_/-]|\.[A-Za-z0-9])")
    return frozenset(k for k, text in _IMAGE_JOBS.items() if pattern.search(text))


def reduced(path: str, keys: frozenset[str]) -> frozenset[str]:
    """A pull request's keys for `path`: shared code that would build every image builds the
    REPRESENTATIVE images and those whose job names it; the S31 only for its own paths."""
    if not IMAGES_SET <= keys or match(path, FULL_INPUTS):
        return keys
    named = named_by(path)
    s31 = {S31} if S31 in keys and (match(path, S31_OWN) or S31 in named) else set()
    return (keys - IMAGES_SET - {S31}) | REPRESENTATIVE | (named & IMAGES_SET) | s31


def full_ci(files: list[str], labels=()) -> tuple[bool, str]:
    """Whether a pull request runs every job: the label full-ci, or a change to the CI definition."""
    if FULL_LABEL in labels:
        return True, f"label {FULL_LABEL}"
    for f in files:
        if match(f, FULL_INPUTS):
            return True, f
    return False, ""


def select_ci(files: list[str], reduce: bool = False) -> dict[str, tuple[bool, str]]:
    """The jobs `files` select; `reduce`: a pull request's selection (REPRESENTATIVE images for shared code)."""
    out = {k: (False, "") for k in CI_KEYS}
    for f in files:
        keys = ci_keys(f)
        for k in (reduced(f, keys) if reduce else keys):
            if not out[k][0]:
                out[k] = (True, f)
    return out


def select_release(files: list[str], labels: list[str]) -> tuple[bool, str]:
    if RELEASE_LABEL in labels:
        return True, f"label {RELEASE_LABEL}"
    for f in files:
        if match(f, RELEASE_INPUTS) and not match(f, RELEASE_EXCLUDE):
            return True, f
    return False, ""


# --- fuzz: crate graph and target imports ------------------------------------

def _deps(manifest: dict, workspace_paths: dict[str, str], base: Path) -> set[str]:
    """Path dependencies (directories relative to ROOT) of a manifest."""
    tables = [manifest.get(k, {}) for k in ("dependencies", "build-dependencies")]
    for t in manifest.get("target", {}).values():
        tables += [t.get(k, {}) for k in ("dependencies", "build-dependencies")]
    out = set()
    for table in tables:
        for name, spec in table.items():
            if not isinstance(spec, dict):
                continue
            pkg = spec.get("package", name)
            if "path" in spec:
                out.add((base / spec["path"]).resolve().relative_to(ROOT).as_posix())
            elif spec.get("workspace") and pkg in workspace_paths:
                out.add(workspace_paths[pkg])
    return out


def crate_graph(root: Path = ROOT) -> dict[str, tuple[str, set[str]]]:
    """Each path crate's directory -> (its library name, its path dependencies' directories)."""
    ws = tomllib.loads((root / "Cargo.toml").read_text())
    workspace_paths = {n: s["path"] for n, s in ws["workspace"]["dependencies"].items()
                       if isinstance(s, dict) and "path" in s}
    graph = {}
    for member in [*ws["workspace"]["members"], "fuzz"]:
        manifest = tomllib.loads((root / member / "Cargo.toml").read_text())
        name = manifest["package"]["name"]
        lib = manifest.get("lib", {}).get("name", name).replace("-", "_")
        graph[member] = (lib, _deps(manifest, workspace_paths, root / member))
    return graph


def dependents(graph: dict[str, tuple[str, set[str]]], crate: str) -> set[str]:
    """`crate` and every crate that links it."""
    out, todo = {crate}, [crate]
    while todo:
        c = todo.pop()
        for d, (_, deps) in graph.items():
            if c in deps and d not in out:
                out.add(d)
                todo.append(d)
    return out


def fuzz_targets() -> list[str]:
    return sorted(p.stem for p in (FUZZ / "fuzz_targets").glob("*.rs"))


def target_uses(graph: dict[str, tuple[str, set[str]]]) -> dict[str, set[str]]:
    """Each target -> the crate directories and fuzz/src modules (`fuzz/src/<m>.rs`) it names."""
    by_lib = {lib: d for d, (lib, _) in graph.items()}
    modules = {}
    for m in (FUZZ / "src").glob("*.rs"):
        text = m.read_text()
        modules[m.stem] = {by_lib[n] for n in re.findall(r"\b([a-z_][a-z0-9_]*)::", text) if n in by_lib}
    uses = {}
    for t in fuzz_targets():
        text = (FUZZ / "fuzz_targets" / f"{t}.rs").read_text()
        names = set(re.findall(r"\b([a-z_][a-z0-9_]*)::", text))
        crates = {by_lib[n] for n in names if n in by_lib and by_lib[n] != "fuzz"}
        for m in re.findall(r"\bhub_fuzz::([a-z_][a-z0-9_]*)", text):
            crates |= modules.get(m, set()) | {f"fuzz/src/{m}.rs"}
        uses[t] = crates
    return uses


def select_fuzz(files: list[str]) -> dict[str, str]:
    """The targets a pull request's files reach -> the file that selected each."""
    graph = crate_graph()
    uses = target_uses(graph)
    targets = fuzz_targets()
    picked: dict[str, str] = {}

    def pick(ts, why):
        for t in ts:
            picked.setdefault(t, why)

    for f in files:
        if match(f, FUZZ_ALL):
            pick(targets, f)
            continue
        if match(f, FUZZ_NONE):
            continue
        m = re.fullmatch(r"fuzz/(?:fuzz_targets/([^/]+)\.rs|seeds/([^/]+)/.*|dict/([^/]+)\.dict)", f)
        if m:
            pick([t for t in m.groups() if t in targets], f)
            continue
        if f.startswith("fuzz/src/"):
            pick([t for t in targets if f in uses[t]], f)
            continue
        crate = next((d for d in graph if f.startswith(d + "/")), None)
        if crate is None or crate == "fuzz" or not match(f[len(crate) + 1:], CRATE_CODE):
            continue
        reach = dependents(graph, crate)
        pick([t for t in targets if uses[t] & reach], f)
    return dict(sorted(picked.items()))


# --- command line --------------------------------------------------------------

def changed_files() -> list[str]:
    out = subprocess.run(["git", "diff", "--name-only", "--no-renames", "HEAD^1", "HEAD"],
                         cwd=ROOT, check=True, capture_output=True, text=True).stdout
    return [line for line in out.splitlines() if line]


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("workflow", choices=("ci", "release", "fuzz"))
    parser.add_argument("--event", default="pull_request")
    parser.add_argument("--labels", default="", help="the pull request's labels, comma-separated")
    parser.add_argument("--files", nargs="*", help="changed files (default: git diff HEAD^1 HEAD)")
    args = parser.parse_args(argv)
    every = args.event != "pull_request"
    files = [] if every else (args.files if args.files is not None else changed_files())
    labels = [x for x in args.labels.split(",") if x]
    if not every:
        print(f"{len(files)} changed files", file=sys.stderr)
    if args.workflow == "ci":
        full, fwhy = (True, args.event) if every else full_ci(files, labels)
        picked = {k: (True, args.event) for k in CI_KEYS} if every else select_ci(files, reduce=not full)
        for k, (on, why) in picked.items():
            print(f"{k}={'true' if on else 'false'}")
            print(f"  {k}: {'run' if on else 'skip'}{f' ({why})' if on else ''}", file=sys.stderr)
        print(f"full={'true' if full else 'false'}")
        note = (f"yes ({fwhy})" if full else
                f"no (pull request: {', '.join(sorted(REPRESENTATIVE))} for shared code; label {FULL_LABEL}: all)")
        print(f"  every image and Linux architecture: {note}", file=sys.stderr)
    elif args.workflow == "release":
        on, why = (True, args.event) if every else select_release(files, labels)
        print(f"release={'true' if on else 'false'}")
        print(f"  release dry run: {'run' if on else 'skip'}{f' ({why})' if on else ''}", file=sys.stderr)
    else:
        picked = {t: args.event for t in fuzz_targets()} if every else select_fuzz(files)
        print(f"targets={' '.join(picked)}")
        for t in fuzz_targets():
            print(f"  {t}: {'run (' + picked[t] + ')' if t in picked else 'skip'}", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
