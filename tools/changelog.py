#!/usr/bin/env python3
"""Changelog fragments (changelog.d/, CONTRIBUTING.md "Changelog").

A pull request with a user-visible change adds one file of its own,
`changelog.d/<slug>.md`, instead of editing CHANGELOG.md: parallel pull
requests then never touch the same lines. A fragment is one or more
categories, each a `### <Category>` heading followed by its bullet(s): one
line per change, for users, with a link to the details:

    ### Fixes

    - The radio card names the firmware again ([#123](https://github.com/faronov/zigbee-rs-hub/pull/123))

The release pull request assembles them into the release's section of
CHANGELOG.md and deletes them (`build`); CHANGELOG.md has no Unreleased
section. A section is the release's notes: about 100 words, a warning above
WORDS_WARN, an error above WORDS_MAX.

    tools/changelog.py check                         # the fragments' format (CI)
    tools/changelog.py preview [--version X.Y.Z]     # the section build would write
    tools/changelog.py build --version X.Y.Z [--date YYYY-MM-DD]
"""

from __future__ import annotations

import argparse
import datetime
import os
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
FRAGMENTS = "changelog.d"
CHANGELOG = "CHANGELOG.md"
# The categories a fragment may use, in the order of a release's section, and
# the headings they are written under.
CATEGORIES = ("New", "Experimental", "Changes", "Fixes", "Before you update", "Known limitations")
HEADINGS = {c: "What's new" for c in CATEGORIES[:4]} | {c: c for c in CATEGORIES[4:]}
WORDS_WARN, WORDS_MAX = 120, 150
ENTRY_WORDS_MAX = 40
# The sections up to this release were written before the limit.
UNLIMITED_UNTIL = (0, 7, 11)
NAME_RE = re.compile(r"^[a-z0-9][a-z0-9._-]*\.md$")
CATEGORY_RE = re.compile(r"^### (.+?)\s*$")
VERSION_RE = re.compile(r"^[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.]+)?$")
SECTION_RE = re.compile(r"^## ")
RELEASE_RE = re.compile(r"^## ([0-9]+)\.([0-9]+)\.([0-9]+)(\S*)")
LINK_RE = re.compile(r"\]\([^)\s]+\)")
UNRELEASED_RE = re.compile(r"^## \[?unreleased\]?\s*$", re.I)


class FragmentError(Exception):
    pass


def words(text: str) -> int:
    """The words a reader sees: without link targets and list marks."""
    return sum(1 for w in LINK_RE.sub("]", text).split() if re.search(r"\w", w))


def fragment_files(root: Path) -> list[Path]:
    d = root / FRAGMENTS
    if not d.is_dir():
        return []
    return sorted(p for p in d.iterdir() if p.is_file() and p.name != "README.md" and not p.name.startswith("."))


def parse(path: Path) -> dict[str, str]:
    """A fragment's categories -> their body (bullets), in the file's order; FragmentError on a bad format."""
    rel = f"{FRAGMENTS}/{path.name}"
    if not NAME_RE.match(path.name):
        raise FragmentError(f"{rel}: the name must be <slug>.md (lowercase letters, digits, '-', '_', '.')")
    try:
        text = path.read_text(encoding="utf-8")
    except UnicodeDecodeError:
        raise FragmentError(f"{rel}: not UTF-8") from None
    out: dict[str, list[str]] = {}
    current = None
    for no, line in enumerate(text.splitlines(), 1):
        if line != line.rstrip():
            raise FragmentError(f"{rel}:{no}: trailing whitespace")
        m = CATEGORY_RE.match(line)
        if m:
            cat = m.group(1)
            if cat not in CATEGORIES:
                raise FragmentError(f"{rel}:{no}: unknown category {cat!r}; one of: {', '.join(CATEGORIES)}")
            if cat in out:
                raise FragmentError(f"{rel}:{no}: category {cat!r} twice")
            current = cat
            out[cat] = []
            continue
        if line.lstrip().startswith("#"):
            raise FragmentError(f"{rel}:{no}: only '### <Category>' headings (the release's section has the others)")
        if current is None:
            if line.strip():
                raise FragmentError(f"{rel}:{no}: a fragment starts with '### <Category>' ({', '.join(CATEGORIES)})")
            continue
        if not any(l.strip() for l in out[current]) and line.strip() and not line.startswith("- "):
            raise FragmentError(f"{rel}:{no}: a category's entries are a bullet list ('- What changed ([#1](...))')")
        if line.strip():
            if not line.startswith("- "):
                raise FragmentError(f"{rel}:{no}: one line per change ('- ...'); the details are behind its link")
            if not LINK_RE.search(line):
                raise FragmentError(f"{rel}:{no}: no link to the issue, pull request or guide with the details")
            if words(line) > ENTRY_WORDS_MAX:
                raise FragmentError(f"{rel}:{no}: {words(line)} words, at most {ENTRY_WORDS_MAX}")
        out[current].append(line)
    if not out:
        raise FragmentError(f"{rel}: empty; a fragment starts with '### <Category>' ({', '.join(CATEGORIES)})")
    bodies = {}
    for cat, lines in out.items():
        body = "\n".join(lines).strip("\n")
        if not body.strip():
            raise FragmentError(f"{rel}: category {cat!r} has no entry")
        bodies[cat] = body
    return bodies


def added_at(root: Path, path: Path) -> int:
    """When the fragment was added (commit time; not yet committed: now)."""
    rel = path.relative_to(root).as_posix()
    try:
        out = subprocess.run(["git", "log", "--diff-filter=A", "--format=%ct", "-1", "--", rel],
                             cwd=root, check=True, capture_output=True, text=True).stdout.strip()
    except (OSError, subprocess.CalledProcessError):
        out = ""
    return int(out) if out else 2**62


def section(root: Path, version: str, date: str) -> tuple[str, list[Path]]:
    """The release's CHANGELOG.md section from the fragments (newest first within a category), and the fragments."""
    files = fragment_files(root)
    parsed = [(added_at(root, f), f.name, parse(f)) for f in files]
    # Newest first, as CHANGELOG.md's entries were written; same commit: by name.
    parsed.sort(key=lambda x: (-x[0], x[1]))
    lines = [f"## {version} ({date})", ""]
    for heading in dict.fromkeys(HEADINGS.values()):
        bodies = [p[cat] for cat in CATEGORIES if HEADINGS[cat] == heading for _, _, p in parsed if cat in p]
        if bodies:
            lines += [f"### {heading}", "", "\n".join(bodies), ""]
    return "\n".join(lines), files


def check_changelog(root: Path) -> list[str]:
    path = root / CHANGELOG
    if not path.exists():
        return []
    errors = []
    for no, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        if UNRELEASED_RE.match(line):
            errors.append(f"{CHANGELOG}:{no}: no Unreleased section: a change's entry is a fragment "
                          f"in {FRAGMENTS}/ (CONTRIBUTING.md, \"Changelog\")")
    return errors


def section_lengths(changelog: str) -> list[tuple[str, int]]:
    """(version, words) of each release's section that the limit applies to."""
    out: list[tuple[str, int]] = []
    limited = False
    for line in changelog.splitlines():
        m = RELEASE_RE.match(line)
        if m:
            limited = tuple(map(int, m.groups()[:3])) > UNLIMITED_UNTIL
            if limited:
                out.append((".".join(m.groups()[:3]) + m.group(4), 0))
        elif SECTION_RE.match(line):
            limited = False
        elif limited:
            out[-1] = (out[-1][0], out[-1][1] + words(line))
    return out


def lengths(root: Path) -> tuple[list[str], list[str]]:
    """Errors and warnings: sections that are too long to be read."""
    path = root / CHANGELOG
    sections = section_lengths(path.read_text(encoding="utf-8")) if path.exists() else []
    text = "is the text of the release page: about 100 words, one line per change"
    errors = [f"{CHANGELOG}: {v} has {n} words, at most {WORDS_MAX}: it {text}" for v, n in sections if n > WORDS_MAX]
    warnings = [f"{CHANGELOG}: {v} has {n} words: it {text}" for v, n in sections if WORDS_WARN < n <= WORDS_MAX]
    return errors, warnings


def check(root: Path) -> list[str]:
    errors = check_changelog(root)
    for f in fragment_files(root):
        try:
            parse(f)
        except FragmentError as e:
            errors.append(str(e))
    return errors + lengths(root)[0]


def insert(changelog: str, version: str, text: str) -> str:
    """CHANGELOG.md with `text` as the first release section (above the newest one)."""
    lines = changelog.splitlines(keepends=True)
    for line in lines:
        if line.startswith(f"## {version} ") or line.rstrip("\n") == f"## {version}":
            raise FragmentError(f"{CHANGELOG} already has a section for {version}")
        if UNRELEASED_RE.match(line.rstrip("\n")):
            raise FragmentError(f"{CHANGELOG} has an Unreleased section: move it into {FRAGMENTS}/ first")
    at = next((i for i, l in enumerate(lines) if SECTION_RE.match(l)), len(lines))
    head = "".join(lines[:at]).rstrip("\n") + "\n\n"
    rest = "".join(lines[at:])
    return head + text.rstrip("\n") + "\n" + ("\n" + rest if rest else "")


def build(root: Path, version: str, date: str) -> int:
    text, files = section(root, version, date)
    if not files:
        raise FragmentError(f"no fragments in {FRAGMENTS}/")
    path = root / CHANGELOG
    path.write_text(insert(path.read_text(encoding="utf-8"), version, text), encoding="utf-8")
    for f in files:
        f.unlink()
    print(f"{CHANGELOG}: ## {version} ({date}) from {len(files)} fragments; removed them from {FRAGMENTS}/")
    n = words(text.split("\n", 1)[1])
    print(f"{n} words. Read it as a user: keep about 100 words, and \"Before you update\" only if something must be done.")
    return 0


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--root", type=Path, default=ROOT)
    sub = ap.add_subparsers(dest="cmd", required=True)
    sub.add_parser("check", help="check the fragments' format and that CHANGELOG.md has no Unreleased section")
    pv = sub.add_parser("preview", help="print the section build would write")
    pv.add_argument("--version", default="X.Y.Z")
    pv.add_argument("--date", default=datetime.date.today().isoformat())
    b = sub.add_parser("build", help="write the release's section into CHANGELOG.md and delete the fragments")
    b.add_argument("--version", required=True)
    b.add_argument("--date", default=datetime.date.today().isoformat())
    args = ap.parse_args(argv)
    root = args.root.resolve()
    ci = bool(os.environ.get("GITHUB_ACTIONS"))
    try:
        if args.cmd == "check":
            errors = check(root)
            for e in errors:
                print(f"::error::{e}" if ci else f"error: {e}")
            for w in lengths(root)[1]:
                print(f"::warning::{w}" if ci else f"warning: {w}")
            print(f"changelog: {len(fragment_files(root))} fragments, {len(errors)} errors")
            return 1 if errors else 0
        if args.cmd == "build" and not VERSION_RE.match(args.version):
            raise FragmentError(f"not a version: {args.version}")
        if not re.fullmatch(r"\d{4}-\d{2}-\d{2}", args.date):
            raise FragmentError(f"not a date (YYYY-MM-DD): {args.date}")
        if args.cmd == "preview":
            print(section(root, args.version, args.date)[0])
            return 0
        return build(root, args.version, args.date)
    except FragmentError as e:
        print(f"error: {e}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
