#!/usr/bin/env python3
"""Golden release manifests: CI's release dry runs against a committed snapshot (RFC 0001).

tools/release-images.py takes every release value from the board registry (boards/generated/images.json).
This keeps an independent record of what the six dry runs write, so a change to the registry, the tool or the
workflows that changes a manifest shows up as a diff of tools/golden/release-manifest-<run>.json in its PR.

The snapshot is the manifest without what differs between any two runs or releases: the date, commit and
build id; every sha256, ELF hash and file size (the firmware's build stamps and code); the components,
toolchain and ZRHP protocol (dependency versions); and the release's, the updater's and tbr-bridge's
version numbers, written as <version>, <safeboot> and <bridge> wherever they appear (file names, app
versions, install steps).

    tools/manifest-golden.py --check MANIFEST GOLDEN   # exit 1 with a diff if they differ
    tools/manifest-golden.py --write MANIFEST GOLDEN   # (re)write the snapshot
"""

from __future__ import annotations

import argparse
import difflib
import json
from pathlib import Path
import sys

DROP = {"sha256", "elf_sha256", "safeboot_elf_sha256", "size", "date", "commit", "build_id", "components",
        "toolchain", "zrhp"}
VERSIONS = {"zrh-safeboot (updater)": "<safeboot>", "tbr-bridge (bridge mode)": "<bridge>"}


def normalize(manifest: dict) -> dict:
    """The manifest as its snapshot: stamps and dependency versions out, version numbers as placeholders."""
    names = {manifest["version"]: "<version>"}
    for component, placeholder in VERSIONS.items():
        if manifest.get("components", {}).get(component):
            names.setdefault(manifest["components"][component], placeholder)
    # Longest first: a version that contains another is replaced whole.
    order = sorted(names, key=len, reverse=True)

    def text(s: str) -> str:
        for v in order:
            s = s.replace(v, names[v])
        return s

    def walk(x):
        if isinstance(x, dict):
            return {k: walk(v) for k, v in x.items() if k not in DROP}
        if isinstance(x, list):
            return [walk(v) for v in x]
        return text(x) if isinstance(x, str) else x

    return walk(manifest)


def render(manifest: dict) -> str:
    return json.dumps(normalize(manifest), indent=1, ensure_ascii=False) + "\n"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--check", action="store_true")
    mode.add_argument("--write", action="store_true")
    parser.add_argument("manifest", type=Path)
    parser.add_argument("golden", type=Path)
    args = parser.parse_args()
    now = render(json.loads(args.manifest.read_text()))
    if args.write:
        args.golden.parent.mkdir(parents=True, exist_ok=True)
        args.golden.write_text(now)
        print(f"wrote {args.golden}")
        return 0
    want = args.golden.read_text() if args.golden.is_file() else ""
    if now == want:
        print(f"{args.manifest}: as {args.golden}")
        return 0
    sys.stdout.writelines(difflib.unified_diff(want.splitlines(True), now.splitlines(True), str(args.golden),
                                               f"{args.manifest} (normalized)"))
    print(f"\n{args.manifest} differs from {args.golden}: if the change is intended, "
          f"tools/manifest-golden.py --write {args.manifest} {args.golden} (from CI's dry-run artifact)",
          file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main())
