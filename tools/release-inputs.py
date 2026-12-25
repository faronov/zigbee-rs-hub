#!/usr/bin/env python3
"""What the release's build jobs hand to its packaging (hub-release.yml).

The release's images are built by one job per group (tools/release-group.sh
GROUP, side by side) and packaged by one job (tools/release-images.py), which
reads ELFs, bootloaders and sdkconfigs from the builds' target dirs. This tool
moves those files between the jobs and checks them:

    tools/release-inputs.py groups [--no-donglem]           # a JSON list, for the matrix
    tools/release-inputs.py s32c1i GROUP                    # the checks of the group's ELFs for S32C1I and the like
    tools/release-inputs.py pack GROUP --commit SHA --out DIR
    tools/release-inputs.py collect DIR --commit SHA --digests JSON [--no-donglem]

`pack` copies the group's files into DIR under their paths, with INDEX, which
names each file's size and SHA-256, and prints `GROUP=<SHA-256 of INDEX>`: the
job's output, which reaches the collecting job apart from the artifact.

`collect` puts the files of every group in place (DIR: one directory per group,
the downloaded artifacts). It fails closed: every group must be there with its
digest and this commit, its files exactly those the group must have, each with
the SHA-256 recorded where it was built; and every ELF whose Rust heap is in
PSRAM (release-images.py --list-elfs) must have passed the S32C1I check there,
every one whose heap is partly in the ESP32's IRAM (docs/iram-heap.md) the scan
for what corrupts data in it.
"""

from __future__ import annotations

import argparse
import functools
import glob
import hashlib
import importlib.util
import json
from pathlib import Path, PurePosixPath
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parent.parent
INDEX = "release-inputs.json"
# The S32C1I check's record of a group (`s32c1i`), read by `pack`.
CHECKED = "target/release-s32c1i.json"
ARTIFACT = "release-image-"
S3 = "xtensa-esp32s3-espidf"

# ESP-IDF's partition table tool, which tools/make-partition-table.sh runs: the packaging job has no ESP-IDF.
GEN_PART = ".embuild/espressif/esp-idf/*/components/partition_table/gen_esp32part.py"

# Per group (tools/release-group.sh builds them): the images it builds, by their
# ids in boards/generated/images.json; whether it builds their updater; ELFs that
# are no hub image; and files of ESP-IDF itself (glob patterns, one file each). A shared target dir is one group's (target/: the 4 MB
# quad build, whose bootloader every Thread BR image ships; the bridge and the
# Dongle Max are built into target/ in jobs of their own).
GROUPS: dict[str, dict] = {
    "tbr-8mb": {"images": ["thread-br-s3-hub-8mb", "thread-br-s3-hub-8mb-devtools"]},
    "tbr-8mb-opi": {"images": ["thread-br-s3-hub-8mb-opi", "thread-br-s3-hub-8mb-devtools-opi"]},
    "tbr-4mb": {"images": ["thread-br-s3-hub-4mb"], "idf_tools": [GEN_PART]},
    "tbr-4mb-opi": {"images": ["thread-br-s3-hub-4mb-opi"]},
    "tbr-bridge": {"images": [], "elfs": [f"target/{S3}/release/tbr-bridge",
                                          f"target-safeboot/{S3}/release/zrh-safeboot"]},
    "donglem": {"images": ["sonoff-dongle-max", "sonoff-dongle-max-devtools"]},
    "lite": {"images": ["hmg01-plus", "hmg01-plus-znp"], "updater": True},
    "gw90": {"images": ["avatto-gw90"], "updater": True},
    "gw03": {"images": ["eachen-zb-gw03"], "updater": True},
    "s3mg21": {"images": ["s3-mg21"], "updater": True},
    "s3mg21-usj": {"images": ["s3-mg21-usj"], "updater": True},
    "mp10": {"images": ["sonoff-dongle-mp10"], "updater": True},
    "zbbp": {"images": ["zbbridge-pro"], "updater": True},
    "pr2": {"images": ["sonoff-zbbridge-pr2"], "updater": True},
    "pr2-matter": {"images": ["sonoff-zbbridge-pr2-matter"]},
}
# Left out of a release without the Dongle Max (HUB_RELEASE_DONGLEM=false).
DONGLEM = "donglem"
# The images whose ESP-IDF build release-images.py reads (its bootloader, its sdkconfig): not the Thread BR
# board's others (they ship the 4 MB quad build's bootloader) nor the Dongle Max's (SONOFF's stays).
IDF_BUILDS = {"thread-br-s3-hub-4mb", "hmg01-plus", "hmg01-plus-znp", "avatto-gw90", "eachen-zb-gw03", "s3-mg21",
              "s3-mg21-usj", "sonoff-dongle-mp10", "zbbridge-pro", "sonoff-zbbridge-pr2",
              "sonoff-zbbridge-pr2-matter"}


class InputsError(Exception):
    pass


def release_images():
    spec = importlib.util.spec_from_file_location("release_images", ROOT / "tools/release-images.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


@functools.cache
def images() -> dict[str, dict]:
    return {i["id"]: i for i in json.loads((ROOT / "boards/generated/images.json").read_text())["images"]}


def groups(donglem: bool = True) -> list[str]:
    return [g for g in GROUPS if donglem or g != DONGLEM]


def elfs(group: str) -> list[str]:
    """The ELFs the group must build, by their paths."""
    table, out = images(), list(GROUPS[group].get("elfs", []))
    for i in (table[name] for name in GROUPS[group]["images"]):
        out.append(f"{i['target_dir']}/{i['rust_target']}/release/{i['package']}")
        if GROUPS[group].get("updater"):
            out.append(f"{i['updater']['target_dir']}/{i['rust_target']}/release/zrh-safeboot")
    return list(dict.fromkeys(out))


def idf_builds(group: str, root: Path) -> list[str]:
    """The bootloader and sdkconfig of each of the group's ESP-IDF builds release-images.py reads (every
    build of the image's firmware in its target dir), and its `idf_tools`."""
    table, out = images(), []
    for i in (table[name] for name in GROUPS[group]["images"] if name in IDF_BUILDS):
        found = []
        for d in sorted(glob.glob(str(root / i["target_dir"] / i["rust_target"] / "release/build/esp-idf-sys-*/out"))):
            config, boot = Path(d, "sdkconfig"), Path(d, "build/bootloader/bootloader.bin")
            if (config.is_file() and boot.is_file()
                    and f'CONFIG_APP_PROJECT_VER="{i["firmware"]}-' in config.read_text()):
                found += [p.relative_to(root).as_posix() for p in (config, boot)]
        if not found:
            raise InputsError(f"{group}: no ESP-IDF build of {i['firmware']} in {i['target_dir']}/")
        out += found
    for pattern in GROUPS[group].get("idf_tools", []):
        found = [Path(f).relative_to(root).as_posix() for f in glob.glob(str(root / pattern))]
        if len(found) != 1:
            raise InputsError(f"{group}: expected one {pattern}, found {found}")
        out += found
    return list(dict.fromkeys(out))


def is_idf_file(group: str, path: str) -> bool:
    """Whether `path` is where one of the group's ESP-IDF builds keeps its bootloader or sdkconfig, or one of
    its `idf_tools`."""
    p = PurePosixPath(path)
    return any(p.match(pattern) for pattern in GROUPS[group].get("idf_tools", [])) or any(p.match(f"{i['target_dir']}/{i['rust_target']}/release/build/esp-idf-sys-*/out/{f}")
               for i in (images()[name] for name in GROUPS[group]["images"] if name in IDF_BUILDS)
               for f in ("sdkconfig", "build/bootloader/bootloader.bin"))


def sha256(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def psram_elfs(donglem: bool = True) -> dict[str, str]:
    """ELF path -> chip of every released hub image whose Rust heap is in PSRAM (release-images.py)."""
    cmd = [sys.executable, "tools/release-images.py", "--list-elfs", "--boards", "all" if donglem else "tbr",
           "--zbbp", "--s3mg21", "--mp10", "--pr2", "--pr2-matter"]
    out = subprocess.run(cmd, cwd=ROOT, check=True, capture_output=True, text=True).stdout
    found = {elf: chip for chip, elf in (line.split() for line in out.splitlines())}
    if not found:
        raise InputsError("release-images.py --list-elfs lists nothing")
    return found


# In the sdkconfig list of every image with the IRAM heap.
IRAM_HEAP = "firmware/gateway/sdkconfig.iram-heap"


def iram_elfs(donglem: bool = True) -> set[str]:
    """The ELF of every released image whose Rust heap is partly in the ESP32's IRAM."""
    table = images()
    return {f"{i['target_dir']}/{i['rust_target']}/release/{i['package']}" for g in groups(donglem)
            for i in (table[name] for name in GROUPS[g]["images"]) if IRAM_HEAP in i["sdkconfig"]}


def objdump(chip: str) -> str:
    found = sorted(glob.glob(str(ROOT / f".embuild/espressif/tools/**/xtensa-{chip}-elf-objdump"), recursive=True))
    if not found:
        raise InputsError(f"no xtensa-{chip}-elf-objdump")
    return found[0]


def check_iram(group: str) -> dict[str, str]:
    """The scan of the group's ELFs with the IRAM heap for instructions that corrupt data there; path ->
    SHA-256 of what passed. Its positive control runs in ci.yml, with the image's other checks."""
    checked = {}
    for elf in sorted(iram_elfs() & set(elfs(group))):
        print(f"{elf}:", flush=True)
        if not (ROOT / elf).is_file():
            raise InputsError(f"{elf} missing")
        subprocess.run(["tools/check-iram-heap.py", objdump("esp32"), elf], cwd=ROOT, check=True)
        checked[elf] = sha256(ROOT / elf)
    return checked


def check_s32c1i(group: str) -> dict[str, str]:
    """The S32C1I check of the group's ELFs whose Rust heap is in PSRAM, where S32C1I is not atomic between
    the cores (the 0.2.0 crashes); path -> SHA-256 of what passed. Then, per chip, ci.yml's positive
    control: Rust atomics built with S32C1I must fail the check, each of the control's six found."""
    listed = {e: c for e, c in psram_elfs().items() if e in elfs(group)}
    checked = {}
    for elf, chip in listed.items():
        print(f"{elf}:", flush=True)
        if not (ROOT / elf).is_file():
            raise InputsError(f"{elf} missing")
        subprocess.run(["tools/check-s32c1i.sh", objdump(chip), elf], cwd=ROOT, check=True)
        checked[elf] = sha256(ROOT / elf)
    for chip in sorted(set(listed.values())):
        triple = f"xtensa-{chip}-none-elf"
        subprocess.run(["cargo", "+esp", "rustc", "-q", "--release", "-Zbuild-std=core", "--target", triple,
                        "--manifest-path", "tools/s32c1i-control/Cargo.toml", "--target-dir", "target/s32c1i-control",
                        "--", "--emit=obj", "-Zfunction-sections=no"], cwd=ROOT, check=True)
        objects = sorted(glob.glob(str(ROOT / f"target/s32c1i-control/{triple}/release/deps/s32c1i_control-*.o")))
        if len(objects) != 1:
            raise InputsError(f"the S32C1I control's objects: {objects}")
        run = subprocess.run(["tools/check-s32c1i.sh", objdump(chip), objects[0]], cwd=ROOT, stdout=subprocess.PIPE,
                             text=True)
        print(run.stdout)
        hits = sum(line.startswith("S32C1I compare-and-set in Rust") for line in run.stdout.splitlines())
        if run.returncode != 1 or hits != 6:
            raise InputsError(f"the S32C1I check found {hits} of the {chip} control's 6 (exit {run.returncode})")
    return checked


def pack(group: str, commit: str, out: Path, root: Path = ROOT) -> str:
    """Copies the group's files and writes their index; the index's SHA-256."""
    if out.exists() and any(out.iterdir()):
        raise InputsError(f"{out} is not empty")
    files = {}
    for path in elfs(group) + idf_builds(group, root):
        source, target = root / path, out / path
        if not source.is_file():
            raise InputsError(f"{group}: {path} missing")
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source, target)
        files[path] = {"size": target.stat().st_size, "sha256": sha256(target)}
    checked = json.loads((root / CHECKED).read_text()) if (root / CHECKED).is_file() else {}
    index = {"group": group, "commit": commit, "files": files, "s32c1i": checked}
    (out / INDEX).write_text(json.dumps(index, indent=1, sort_keys=True) + "\n")
    return sha256(out / INDEX)


def collect(source: Path, commit: str, digests: dict[str, str], donglem: bool = True, root: Path = ROOT,
            psram: dict[str, str] | None = None) -> dict[str, dict]:
    """Checks every group's files and puts them in place; path -> the file's entry in its index."""
    want = groups(donglem)
    there = sorted(p.name for p in source.iterdir())
    if there != sorted(ARTIFACT + g for g in want):
        missing = sorted(set(want) - {n.removeprefix(ARTIFACT) for n in there})
        raise InputsError(f"build artifacts {there}, expected one per group; missing: {', '.join(missing) or 'none'}")
    placed: dict[str, dict] = {}
    checked: dict[str, str] = {}
    for group in want:
        base = source / (ARTIFACT + group)
        index_file = base / INDEX
        if not index_file.is_file():
            raise InputsError(f"{group}: no {INDEX}")
        if not digests.get(group):
            raise InputsError(f"{group}: its build job recorded no digest")
        if sha256(index_file) != digests[group]:
            raise InputsError(f"{group}: {INDEX} is not the one its build job recorded")
        index = json.loads(index_file.read_text())
        if (index["group"], index["commit"]) != (group, commit):
            raise InputsError(f"{group}: made by group {index['group']} of commit {index['commit']}, expected {commit}")
        found = {p.relative_to(base).as_posix() for p in base.rglob("*") if not p.is_dir()} - {INDEX}
        if found != set(index["files"]):
            raise InputsError(f"{group}: files {sorted(found ^ set(index['files']))} differ from its index")
        lacks = set(elfs(group)) - found
        lacks |= {i["firmware"] + "'s " + f for i in (images()[n] for n in GROUPS[group]["images"] if n in IDF_BUILDS)
                  for f in ("sdkconfig", "bootloader.bin")
                  if not any(q.startswith(f"{i['target_dir']}/{i['rust_target']}/release/build/esp-idf-sys-")
                             and q.endswith("/" + f) for q in found)}
        lacks |= {t for t in GROUPS[group].get("idf_tools", []) if not any(PurePosixPath(q).match(t) for q in found)}
        others = {p for p in found - set(elfs(group)) if not is_idf_file(group, p)}
        if lacks or others:
            raise InputsError(f"{group}: missing {sorted(lacks)}, not the group's {sorted(others)}")
        for path, entry in index["files"].items():
            if path in placed:
                raise InputsError(f"{path}: from two groups")
            file = base / path
            if file.is_symlink() or file.stat().st_size != entry["size"] or sha256(file) != entry["sha256"]:
                raise InputsError(f"{group}: {path} is not the file its build job recorded")
            placed[path] = entry
        checked |= index["s32c1i"]
    for elf in psram if psram is not None else psram_elfs(donglem):
        if elf not in placed or checked.get(elf) != placed[elf]["sha256"]:
            raise InputsError(f"{elf}: no S32C1I check of this ELF in its build job")
    for elf in sorted(iram_elfs(donglem)):
        if elf not in placed or checked.get(elf) != placed[elf]["sha256"]:
            raise InputsError(f"{elf}: no scan for what corrupts data in IRAM of this ELF in its build job")
    for group in want:
        for path in json.loads((source / (ARTIFACT + group) / INDEX).read_text())["files"]:
            target = root / path
            if target.exists():
                raise InputsError(f"{path} exists already")
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(source / (ARTIFACT + group) / path, target)
    return placed


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    p = sub.add_parser("groups")
    p.add_argument("--no-donglem", action="store_true")
    p = sub.add_parser("s32c1i")
    p.add_argument("group", choices=GROUPS)
    p = sub.add_parser("pack")
    p.add_argument("group", choices=GROUPS)
    p.add_argument("--commit", required=True)
    p.add_argument("--out", type=Path, required=True)
    p = sub.add_parser("collect")
    p.add_argument("dir", type=Path)
    p.add_argument("--commit", required=True)
    p.add_argument("--digests", required=True, help="JSON: group -> SHA-256 of its index (the build jobs' outputs)")
    p.add_argument("--no-donglem", action="store_true")
    args = parser.parse_args()
    try:
        if args.command == "groups":
            print(json.dumps(groups(not args.no_donglem)))
        elif args.command == "s32c1i":
            checked = check_s32c1i(args.group) | check_iram(args.group)
            (ROOT / CHECKED).parent.mkdir(exist_ok=True)
            (ROOT / CHECKED).write_text(json.dumps(checked))
        elif args.command == "pack":
            digest = pack(args.group, args.commit, args.out)
            for path, entry in json.loads((args.out / INDEX).read_text())["files"].items():
                print(f"{entry['sha256']}  {path}", file=sys.stderr)
            print(f"{args.group}={digest}")
        else:
            placed = collect(args.dir, args.commit, json.loads(args.digests), not args.no_donglem)
            for path, entry in sorted(placed.items()):
                print(f"{entry['sha256']}  {path}")
            print(f"{len(placed)} files of {len(groups(not args.no_donglem))} build jobs, as recorded there")
    except (InputsError, OSError, ValueError, KeyError, subprocess.CalledProcessError) as error:
        sys.exit(f"release-inputs: {error}")


if __name__ == "__main__":
    main()
