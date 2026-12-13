#!/usr/bin/env python3
"""Check the English/Russian documentation pairs (docs/TRANSLATING.md).

`X.md` is the English source of truth; its translation `X.ru.md` sits next
to it. For every pair the checker verifies:

- the language switch on the first line of both files
  (`**English** | [Русский](X.ru.md)` and `[English](X.md) | **Русский**);
- the source stamp on the second line of `X.ru.md`
  (`<!-- source: X.md sha256:<first 12 hex of sha256(X.md)> -->`); a stamp
  that no longer matches `X.md` is a warning (the translation is stale),
  not an error;
- relative links (and `#anchors`) in both files resolve.

Which files are checked:

- `docs/i18n-scope.txt`: glob patterns of English files that MUST have a
  translation (a missing `X.ru.md` is an error);
- any other English file that has an `X.ru.md` (or the switch line) is
  checked as a pair as well, so new pairs are validated once they land;
- `docs/i18n-exclude.txt`: glob patterns never checked (changelog,
  generated and vendored files);
- an `X.ru.md` without its `X.md` is always an error.

Errors exit 1; warnings use GitHub's `::warning::` annotations under CI.

    tools/docs_i18n_check.py                 # check the repository
    tools/docs_i18n_check.py --stamp FILE.ru.md ...   # write the current source hash
"""

from __future__ import annotations

import argparse
import fnmatch
import hashlib
import os
import re
import subprocess
import sys
import unicodedata
from pathlib import Path
from urllib.parse import unquote

ROOT = Path(__file__).resolve().parent.parent
SCOPE_FILE = "docs/i18n-scope.txt"
EXCLUDE_FILE = "docs/i18n-exclude.txt"

EN_SWITCH = "**English** | [Русский]({ru})"
RU_SWITCH = "[English]({en}) | **Русский**"
STAMP_RE = re.compile(r"^<!-- source: (?P<src>\S+) sha256:(?P<hash>[0-9a-f]{12}) -->$")

FENCE_RE = re.compile(r"^\s{0,3}(`{3,}|~{3,})")
INLINE_CODE_RE = re.compile(r"(`+)(?:(?!\1).)+?\1")
# Link text may wrap across lines, but not across a blank line (a new paragraph).
LINK_RE = re.compile(r"!?\[(?:[^\[\]\n]|\n(?![ \t]*\n)|\[[^\[\]]*\])*\]\(\s*<?([^)\s>]+)>?(?:\s+\"[^\"]*\")?\s*\)")
REFDEF_RE = re.compile(r"^\s{0,3}\[[^\]]+\]:\s*<?(\S+?)>?(?:\s.*)?$")
HTML_LINK_RE = re.compile(r"""<(?:a|img)\b[^>]*?\b(?:href|src)\s*=\s*["']([^"']+)["']""", re.I)
HTML_ID_RE = re.compile(r"""<[a-z]+\b[^>]*?\b(?:id|name)\s*=\s*["']([^"']+)["']""", re.I)
HEADING_RE = re.compile(r"^\s{0,3}(#{1,6})\s+(.*?)\s*#*\s*$")
SETEXT_RE = re.compile(r"^\s{0,3}(=+|-+)\s*$")


def sha12(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()[:12]


def read_patterns(path: Path) -> list[str]:
    if not path.exists():
        return []
    out = []
    for line in path.read_text(encoding="utf-8").splitlines():
        line = line.split("#", 1)[0].strip()
        if line:
            out.append(line)
    return out


def matches(rel: str, patterns: list[str]) -> bool:
    return any(fnmatch.fnmatchcase(rel, p) for p in patterns)


def tracked_markdown(root: Path) -> list[str]:
    """Markdown files git knows or would add (ignored ones left out)."""
    def git(*args: str) -> str:
        return subprocess.run(["git", *args], cwd=root, check=True,
                              capture_output=True, text=True).stdout

    try:
        if Path(git("rev-parse", "--show-toplevel").strip()).resolve() != root:
            raise ValueError("not the repository root")
        out = git("ls-files", "-co", "--exclude-standard", "*.md")
        files = [f for f in out.splitlines() if (root / f).is_file()]
    except (OSError, ValueError, subprocess.CalledProcessError):
        rels = (p.relative_to(root) for p in root.rglob("*.md"))
        files = [str(r) for r in rels if not {".git", "target"} & set(r.parts)]
    return sorted(set(f.replace(os.sep, "/") for f in files))


def ru_of(en: str) -> str:
    return en[:-3] + ".ru.md"


def en_of(ru: str) -> str:
    return ru[:-6] + ".md"


def strip_code(lines: list[str]) -> list[str]:
    """The lines with fenced blocks blanked and inline code removed."""
    out, fence = [], None
    for line in lines:
        m = FENCE_RE.match(line)
        if fence:
            if m and m.group(1)[0] == fence[0] and len(m.group(1)) >= len(fence):
                fence = None
            out.append("")
            continue
        if m:
            fence = m.group(1)
            out.append("")
            continue
        out.append(INLINE_CODE_RE.sub("", line))
    return out


def slugify(text: str) -> str:
    """GitHub's heading anchor."""
    text = re.sub(r"!?\[([^\]]*)\]\([^)]*\)", r"\1", text)
    text = re.sub(r"<[^>]+>", "", text)
    text = text.strip().lower()
    out = []
    for ch in text:
        cat = unicodedata.category(ch)
        if ch in " -":
            out.append("-" if ch == " " else ch)
        elif ch == "_" or cat[0] in "LN" or cat == "Mn":
            out.append(ch)
    return "".join(out)


def anchors(text: str) -> set[str]:
    lines = text.splitlines()
    plain = []
    fence = None
    for line in lines:
        m = FENCE_RE.match(line)
        if fence:
            if m and m.group(1)[0] == fence[0] and len(m.group(1)) >= len(fence):
                fence = None
            plain.append(None)
            continue
        if m:
            fence = m.group(1)
            plain.append(None)
            continue
        plain.append(line)
    found: set[str] = set()
    seen: dict[str, int] = {}

    def add(title: str) -> None:
        slug = slugify(title.replace("`", ""))
        n = seen.get(slug, 0)
        seen[slug] = n + 1
        found.add(slug if n == 0 else f"{slug}-{n}")

    for i, line in enumerate(plain):
        if line is None:
            continue
        m = HEADING_RE.match(line)
        if m:
            add(m.group(2))
        elif (i + 1 < len(plain) and plain[i + 1] is not None and line.strip()
              and SETEXT_RE.match(plain[i + 1]) and not line.lstrip().startswith(("|", "-", "*", ">"))):
            add(line.strip())
        for hid in HTML_ID_RE.findall(line):
            found.add(hid)
    return found


def links(text: str) -> list[tuple[int, str]]:
    """(line, target) of every link; inline links and HTML attributes may wrap across lines."""
    lines = strip_code(text.splitlines())
    joined = "\n".join(lines)
    out = []
    for regex in (LINK_RE, HTML_LINK_RE):
        for m in regex.finditer(joined):
            out.append((joined.count("\n", 0, m.start(1)) + 1, m.group(1)))
    for no, line in enumerate(lines, 1):
        m = REFDEF_RE.match(line)
        if m:
            out.append((no, m.group(1)))
    return sorted(out)


class Report:
    def __init__(self, ci: bool):
        self.ci = ci
        self.errors: list[str] = []
        self.warnings: list[str] = []

    def error(self, file: str, msg: str, line: int | None = None) -> None:
        self.errors.append(self._fmt("error", file, msg, line))

    def warning(self, file: str, msg: str, line: int | None = None) -> None:
        self.warnings.append(self._fmt("warning", file, msg, line))

    def _fmt(self, kind: str, file: str, msg: str, line: int | None) -> str:
        if self.ci:
            loc = f"file={file}" + (f",line={line}" if line else "")
            return f"::{kind} {loc}::{msg}"
        return f"{kind}: {file}" + (f":{line}" if line else "") + f": {msg}"


def check_links(root: Path, rel: str, text: str, rep: Report, cache: dict[str, set[str]]) -> None:
    base = (root / rel).parent
    for line, target in links(text):
        if re.match(r"^[a-z][a-z0-9+.-]*:", target, re.I) or target.startswith("//"):
            continue
        path, _, frag = target.partition("#")
        path = path.split("?", 1)[0]
        if path:
            dest = (base / path).resolve()
            try:
                dest.relative_to(root)
            except ValueError:
                rep.error(rel, f"link leaves the repository: {target}", line)
                continue
            if not dest.exists():
                rep.error(rel, f"broken link: {target}", line)
                continue
            pair = dest.with_name(dest.name[:-3] + ".ru.md")
            if (rel.endswith(".ru.md") and dest.suffix == ".md" and not dest.name.endswith(".ru.md")
                    and pair.is_file() and dest != (root / en_of(rel)).resolve()):
                rep.warning(rel, f"links the English {path} although {pair.name} exists", line)
        else:
            dest = root / rel
        if frag and dest.is_file() and dest.suffix == ".md":
            key = str(dest)
            if key not in cache:
                cache[key] = anchors(dest.read_text(encoding="utf-8"))
            if unquote(frag).lower() not in {a.lower() for a in cache[key]}:
                rep.error(rel, f"broken anchor: {target}", line)


def first_lines(text: str, n: int) -> list[str]:
    lines = text.splitlines()
    return [l.rstrip() for l in lines[:n]] + [""] * (n - len(lines[:n]))


def check(root: Path, ci: bool = False) -> Report:
    rep = Report(ci)
    scope = read_patterns(root / SCOPE_FILE)
    exclude = read_patterns(root / EXCLUDE_FILE)
    files = [f for f in tracked_markdown(root) if not matches(f, exclude)]
    fileset = set(files)
    ru_files = [f for f in files if f.endswith(".ru.md")]
    en_files = [f for f in files if not f.endswith(".ru.md")]

    pairs = []
    untranslated = []
    for en in en_files:
        ru = ru_of(en)
        text = (root / en).read_text(encoding="utf-8")
        has_switch = "[Русский](" in "\n".join(first_lines(text, 3))
        if ru in fileset:
            pairs.append(en)
        elif matches(en, scope):
            rep.error(en, f"no translation: {ru} is missing ({SCOPE_FILE} requires one)")
        elif has_switch:
            rep.error(en, f"the language switch links {Path(ru).name}, which is missing")
        else:
            untranslated.append(en)
    for ru in ru_files:
        if en_of(ru) not in fileset:
            rep.error(ru, f"translation without its source: {en_of(ru)} is missing")

    stale = []
    cache: dict[str, set[str]] = {}
    for en in pairs:
        ru = ru_of(en)
        en_text = (root / en).read_text(encoding="utf-8")
        ru_text = (root / ru).read_text(encoding="utf-8")
        want_en = EN_SWITCH.format(ru=Path(ru).name)
        want_ru = RU_SWITCH.format(en=Path(en).name)
        if first_lines(en_text, 1)[0] != want_en:
            rep.error(en, f"first line must be the language switch: {want_en}", 1)
        head = first_lines(ru_text, 2)
        if head[0] != want_ru:
            rep.error(ru, f"first line must be the language switch: {want_ru}", 1)
        m = STAMP_RE.match(head[1])
        if not m or m.group("src") != Path(en).name:
            rep.error(ru, f"second line must be <!-- source: {Path(en).name} sha256:<12 hex> -->", 2)
        elif m.group("hash") != sha12(root / en):
            stale.append(ru)
            rep.warning(ru, f"translation may be stale: {en} changed since sha256:{m.group('hash')} "
                            f"(now {sha12(root / en)}); update {ru}, then run tools/docs_i18n_check.py --stamp {ru}", 2)
        check_links(root, en, en_text, rep, cache)
        check_links(root, ru, ru_text, rep, cache)

    rep.pairs = pairs  # type: ignore[attr-defined]
    rep.stale = stale  # type: ignore[attr-defined]
    rep.untranslated = untranslated  # type: ignore[attr-defined]
    return rep


def stamp(root: Path, paths: list[str]) -> int:
    rc = 0
    for p in paths:
        ru = Path(p).resolve()
        if not ru.name.endswith(".ru.md"):
            print(f"not a translation: {p}", file=sys.stderr)
            rc = 1
            continue
        en = ru.with_name(ru.name[:-6] + ".md")
        if not en.exists():
            print(f"no source for {p}: {en.name}", file=sys.stderr)
            rc = 1
            continue
        lines = ru.read_text(encoding="utf-8").splitlines(keepends=True)
        line = f"<!-- source: {en.name} sha256:{sha12(en)} -->\n"
        if len(lines) > 1 and STAMP_RE.match(lines[1].rstrip("\n")):
            lines[1] = line
        else:
            lines.insert(1, line)
        ru.write_text("".join(lines), encoding="utf-8")
        print(f"{p}: {line.strip()}")
    return rc


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--root", type=Path, default=ROOT)
    ap.add_argument("--stamp", nargs="+", metavar="FILE.ru.md",
                    help="write the current source hash into these translations")
    ap.add_argument("--list-untranslated", action="store_true",
                    help="list English files outside the scope that have no translation")
    args = ap.parse_args(argv)
    root = args.root.resolve()
    if args.stamp:
        return stamp(root, args.stamp)
    rep = check(root, ci=bool(os.environ.get("GITHUB_ACTIONS")))
    for w in rep.warnings:
        print(w)
    for e in rep.errors:
        print(e)
    if args.list_untranslated:
        for f in rep.untranslated:  # type: ignore[attr-defined]
            print(f"untranslated: {f}")
    print(f"docs i18n: {len(rep.pairs)} pairs, {len(rep.stale)} stale, "  # type: ignore[attr-defined]
          f"{len(rep.untranslated)} English-only files outside {SCOPE_FILE}, "  # type: ignore[attr-defined]
          f"{len(rep.errors)} errors")
    return 1 if rep.errors else 0


if __name__ == "__main__":
    sys.exit(main())
