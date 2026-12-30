#!/usr/bin/env python3
"""Release notes of a hub release (.github/workflows/hub-release.yml).

Only what a user needs: the release's section of CHANGELOG.md (`## X.Y.Z`; a
pre-release X.Y.Z-rc.N uses its own section if there is one, else X.Y.Z's), how
to install or update, and a link to every change since the release before.
Install commands are in the boards' guides, the evidence per image in
compat-passport.json. The section's length is checked by tools/changelog.py.

    tools/release-notes.py --manifest dist/release-manifest.json [--previous hub-vA.B.C] [--require-changelog]
    tools/release-notes.py --changelog CHANGELOG.md --check 0.3.0
"""

from __future__ import annotations

import argparse
import importlib.util
import json
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parent.parent
HEADING = re.compile(r"^## \[?v?([0-9][0-9A-Za-z.+-]*)\]?(?:\s.*)?$")
REPO = "https://github.com/faronov/zigbee-rs-hub"
INSTALL = f"""## Install

- **Update:** *Settings › Firmware › Check for update* in the hub, or in Home Assistant
- **First installation:** [web flasher](https://faronov.github.io/zigbee-rs/flasher/) · [guides for all boards]({REPO}#supported-hardware)
"""
# A manifest marked `"signature": "unsigned"` (release-images.py --unsigned): a development build
# (`-dev.N`; hub-release.yml publishes no other release unsigned).
UNSIGNED = "**Development build, unsigned.** No hub offers it as an update: install it over USB or upload the file.\n"


class NotesError(Exception):
    pass


def changelog_section(text: str, version: str) -> str | None:
    """Body of `## <version>` (or of the base version for a pre-release), without its heading."""
    sections: dict[str, list[str]] = {}
    current = None
    for line in text.splitlines():
        m = HEADING.match(line)
        if m:
            current = m.group(1)
            sections.setdefault(current, [])
        elif line.startswith("## "):
            current = None
        elif current is not None:
            sections[current].append(line)
    for wanted in (version, version.split("-", 1)[0]):
        if wanted in sections:
            body = "\n".join(sections[wanted]).strip()
            return body or None
    return None


def absolute_links(body: str, tag: str) -> str:
    """CHANGELOG.md's links are relative to the repository; a release page needs full ones."""
    return re.sub(r"\]\((?![a-z]+:|#)([^)]+)\)", rf"]({REPO}/blob/{tag}/\1)", body)


def notes(m: dict, changelog: str | None, require: bool, previous: str | None = None) -> str:
    out = [UNSIGNED] if m.get("signature") == "unsigned" else []
    body = changelog_section(changelog, m["version"]) if changelog is not None else None
    if body is None and require:
        raise NotesError(f"CHANGELOG.md has no section for {m['version']}")
    if body:
        out.append(absolute_links(re.sub(r"^### ", "## ", body, flags=re.M), m["tag"]) + "\n")
    out.append(INSTALL)
    details = f"compare/{previous}...{m['tag']}" if previous else f"commits/{m['tag']}"
    out.append(f"[All changes in detail]({REPO}/{details})")
    return "\n".join(out) + "\n"


def load_manifest(path: Path) -> dict:
    """The full manifest of `path` (tools/release-images.py load_manifest: a signed manifest names it)."""
    spec = importlib.util.spec_from_file_location("release_images", Path(__file__).with_name("release-images.py"))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module.load_manifest(path)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--manifest")
    parser.add_argument("--changelog", default=str(ROOT / "CHANGELOG.md"))
    parser.add_argument("--previous", metavar="TAG", help="the release before (for the link to all changes)")
    parser.add_argument("--require-changelog", action="store_true")
    parser.add_argument("--check", metavar="VERSION", help="only check that CHANGELOG.md has the version's section")
    args = parser.parse_args()
    try:
        path = Path(args.changelog)
        changelog = path.read_text() if path.is_file() else None
        if args.check:
            if changelog is None or changelog_section(changelog, args.check) is None:
                raise NotesError(f"{args.changelog} has no section for {args.check}")
            print(f"{args.changelog}: section for {args.check} found")
            return
        if not args.manifest:
            parser.error("--manifest is required")
        sys.stdout.write(notes(load_manifest(Path(args.manifest)), changelog, args.require_changelog, args.previous))
    except (NotesError, OSError, KeyError, json.JSONDecodeError) as error:
        sys.exit(f"release-notes: {error}")


if __name__ == "__main__":
    main()
