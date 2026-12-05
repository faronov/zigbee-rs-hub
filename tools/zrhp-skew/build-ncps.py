#!/usr/bin/env python3
"""Build the zrhp-skew NCP harness (tools/zrhp-skew/ncp) once per zigbee-rs pin.

For every pin of pins.json: a shallow checkout of the pinned revision (a pin
naming a tag must still resolve to its revision), the harness rendered
against it with that revision's apps/ncp-coordinator/Cargo.lock, and its
binary kept as <cache>/bin/<label>-<rev12>. A binary whose inputs (the
revision, the harness sources, the toolchain) are unchanged is not rebuilt.
Writes <cache>/ncps.json, the list the host side reads
(crates/hub-ncp/tests/zrhp_skew.rs, ZRHP_SKEW_NCPS).

    tools/zrhp-skew/build-ncps.py                       # every pin, cache target/zrhp-skew
    tools/zrhp-skew/build-ncps.py --only master
    tools/zrhp-skew/build-ncps.py --stack pr=../zigbee-rs  # also a local checkout (an NCP change under review)
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
BIN = "zrhp-skew-ncp"


class BuildError(Exception):
    pass


def run(*cmd: str, cwd: Path | None = None, capture: bool = False) -> str:
    print("+", " ".join(cmd), file=sys.stderr, flush=True)
    done = subprocess.run(cmd, cwd=cwd, check=True, text=True,
                          stdout=subprocess.PIPE if capture else None)
    return done.stdout.strip() if capture else ""


def load_pins(path: Path) -> list[dict]:
    data = json.loads(path.read_text())
    if data.get("schema") != 1 or not isinstance(data.get("pins"), list) or not data["pins"]:
        raise BuildError(f"{path}: expected schema 1 with pins")
    labels = set()
    for pin in data["pins"]:
        for key in ("label", "ref", "rev", "role"):
            if not isinstance(pin.get(key), str) or not pin[key]:
                raise BuildError(f"{path}: a pin lacks {key}")
        if len(pin["rev"]) != 40 or any(c not in "0123456789abcdef" for c in pin["rev"]):
            raise BuildError(f"{pin['label']}: rev must be a full commit SHA")
        if pin["label"] in labels:
            raise BuildError(f"{path}: label {pin['label']} twice")
        labels.add(pin["label"])
        if not isinstance(pin.get("expect", {}), dict):
            raise BuildError(f"{pin['label']}: expect must be an object")
    return [{**p, "repository": data["repository"]} for p in data["pins"]]


def check_ref(pin: dict) -> str | None:
    """A tag pin must still name its revision; a branch pin may have moved on (a note)."""
    out = run("git", "ls-remote", pin["repository"], f"refs/tags/{pin['ref']}^{{}}", f"refs/tags/{pin['ref']}",
              f"refs/heads/{pin['ref']}", capture=True)
    refs = dict(reversed(line.split("\t", 1)) for line in out.splitlines() if "\t" in line)
    tag = refs.get(f"refs/tags/{pin['ref']}^{{}}") or refs.get(f"refs/tags/{pin['ref']}")
    if tag is not None:
        if tag != pin["rev"]:
            raise BuildError(f"{pin['label']}: tag {pin['ref']} is {tag}, pinned {pin['rev']}")
        return None
    head = refs.get(f"refs/heads/{pin['ref']}")
    if head is None:
        raise BuildError(f"{pin['label']}: {pin['ref']} is neither a tag nor a branch of {pin['repository']}")
    if head != pin["rev"]:
        return f"{pin['label']}: {pin['ref']} is now {head[:12]}; the suite runs the pinned {pin['rev'][:12]}"
    return None


def checkout(pin: dict, cache: Path) -> Path:
    src = cache / "src" / pin["rev"][:12]
    if (src / ".git").is_dir():
        try:
            if run("git", "rev-parse", "HEAD", cwd=src, capture=True) == pin["rev"]:
                return src
        except subprocess.CalledProcessError:
            pass
        shutil.rmtree(src)
    src.mkdir(parents=True)
    run("git", "init", "-q", cwd=src)
    run("git", "fetch", "-q", "--depth", "1", "--no-tags", pin["repository"], pin["rev"], cwd=src)
    run("git", "-c", "advice.detachedHead=false", "checkout", "-q", "FETCH_HEAD", cwd=src)
    if run("git", "rev-parse", "HEAD", cwd=src, capture=True) != pin["rev"]:
        raise BuildError(f"{pin['label']}: checkout is not {pin['rev']}")
    return src


def toolchain() -> str:
    return run("rustc", "-V", capture=True)


def inputs_digest(label: str, rev: str, rustc: str) -> str:
    h = hashlib.sha256()
    for part in (label, rev, rustc, (HERE / "ncp/Cargo.toml.in").read_text(), (HERE / "ncp/src/main.rs").read_text()):
        h.update(part.encode())
        h.update(b"\0")
    return h.hexdigest()


def render(stack: Path, harness: Path) -> None:
    lock = stack / "apps/ncp-coordinator/Cargo.lock"
    if not lock.is_file():
        raise BuildError(f"{lock} missing")
    (harness / "src").mkdir(parents=True, exist_ok=True)
    manifest = (HERE / "ncp/Cargo.toml.in").read_text().replace("@STACK@", stack.resolve().as_posix())
    (harness / "Cargo.toml").write_text(manifest)
    shutil.copyfile(HERE / "ncp/src/main.rs", harness / "src/main.rs")
    # The NCP's own resolution: the harness adds only its package.
    shutil.copyfile(lock, harness / "Cargo.lock")


def binary(label: str, rev: str, cache: Path) -> Path:
    return cache / "bin" / f"{label}-{rev[:12]}"


def up_to_date(label: str, rev: str, cache: Path, rustc: str) -> bool:
    out = binary(label, rev, cache)
    stamp = out.with_name(out.name + ".inputs")
    return out.is_file() and stamp.is_file() and stamp.read_text().strip() == inputs_digest(label, rev, rustc)


def build(label: str, rev: str, stack: Path, cache: Path, rustc: str) -> Path:
    out = binary(label, rev, cache)
    stamp = out.with_name(out.name + ".inputs")
    digest = inputs_digest(label, rev, rustc)
    harness = cache / "harness" / f"{label}-{rev[:12]}"
    if harness.exists():
        shutil.rmtree(harness)
    render(stack, harness)
    target = cache / "target"
    run("cargo", "build", "--quiet", "--manifest-path", str(harness / "Cargo.toml"), "--target-dir", str(target))
    out.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(target / "debug" / BIN, out)
    os.chmod(out, 0o755)
    stamp.write_text(digest + "\n")
    return out


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--pins", default=str(HERE / "pins.json"))
    parser.add_argument("--cache", default=str(ROOT / "target/zrhp-skew"))
    parser.add_argument("--only", action="append", default=[], metavar="LABEL", help="build these pins only")
    parser.add_argument("--stack", action="append", default=[], metavar="LABEL=PATH",
                        help="also a local zigbee-rs checkout (its HEAD; expectations from the newest pin)")
    parser.add_argument("--no-ref-check", action="store_true", help="do not ask the remote where the pinned refs are")
    parser.add_argument("--force", action="store_true", help="rebuild even when up to date")
    args = parser.parse_args()
    try:
        cache = Path(args.cache).resolve()
        pins = load_pins(Path(args.pins))
        if args.only:
            unknown = set(args.only) - {p["label"] for p in pins}
            if unknown:
                raise BuildError(f"no pin {', '.join(sorted(unknown))}")
            pins = [p for p in pins if p["label"] in args.only]
        rustc = toolchain()
        ncps, notes = [], []
        for pin in pins:
            if not args.no_ref_check:
                note = check_ref(pin)
                if note:
                    notes.append(note)
            if not args.force and up_to_date(pin["label"], pin["rev"], cache, rustc):
                path = binary(pin["label"], pin["rev"], cache)
                print(f"{pin['label']}: {path} is up to date", file=sys.stderr)
            else:
                path = build(pin["label"], pin["rev"], checkout(pin, cache), cache, rustc)
            ncps.append({k: pin[k] for k in ("label", "role", "ref", "rev")} | {"expect": pin.get("expect", {}),
                                                                                 "path": str(path)})
        for spec in args.stack:
            label, _, path = spec.partition("=")
            stack = Path(path).resolve()
            if not label or not (stack / "apps/ncp-coordinator").is_dir():
                raise BuildError(f"--stack {spec}: LABEL=PATH of a zigbee-rs checkout")
            rev = run("git", "rev-parse", "HEAD", cwd=stack, capture=True)
            dirty = run("git", "status", "--porcelain", "--untracked-files=no", cwd=stack, capture=True)
            if not args.force and not dirty and up_to_date(label, rev, cache, rustc):
                built = binary(label, rev, cache)
            else:
                built = build(label, rev, stack, cache, rustc)
            ncps.append({"label": label, "role": "local checkout", "ref": str(stack), "rev": rev,
                         "expect": {}, "path": str(built)})
        (cache / "ncps.json").write_text(json.dumps({"schema": 1, "rustc": rustc, "ncps": ncps}, indent=2) + "\n")
        for note in notes:
            print(f"note: {note}", file=sys.stderr)
        print(cache / "ncps.json")
    except (BuildError, OSError, subprocess.CalledProcessError) as error:
        sys.exit(f"build-ncps: {error}")


if __name__ == "__main__":
    main()
