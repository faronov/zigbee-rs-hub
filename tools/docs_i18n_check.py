#!/usr/bin/env python3
"""Check the English/Russian documentation pairs (docs/TRANSLATING.md).

`X.md` is the English source of truth; its translation `X.ru.md` sits next
to it. For every pair the checker verifies:

- the language switch on the first line of both files
  (`**English** | [Русский](X.ru.md)` and `[English](X.md) | **Русский**);
- the source stamps of `X.ru.md`, one per section, so that pull requests
  that translate different sections of one document change different
  lines and merge without conflicts:
  - the second line, `<!-- source: X.md sha256:<12 hex> -->`, stamps the
    text above the first heading (without the language switch);
  - each heading is followed by `<!-- source: #<anchor> sha256:<12 hex> -->`:
    the English section (heading to the next heading of any level, named
    by its GitHub anchor) the Russian one translates, and the first 12 hex
    of the SHA-256 of that English section's text when it was translated.
    A Russian section may carry several stamps (one per English section it
    combines);
  a missing stamp is an error; a stamp that no longer matches the English
  section, a stamp of a section `X.md` no longer has, or an English section
  no stamp names, is a warning (the translation is stale), not an error;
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
    tools/docs_i18n_check.py --stamp FILE.ru.md ...   # stamp every section as translated
    tools/docs_i18n_check.py --stamp FILE.ru.md --only '#anchor' ...   # only these sections
"""

from __future__ import annotations

import argparse
import difflib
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
SECTION_STAMP_RE = re.compile(r"^<!-- source: #(?P<slug>\S*) sha256:(?P<hash>[0-9a-f]{12}) -->$")

FENCE_RE = re.compile(r"^\s{0,3}(`{3,}|~{3,})")
INLINE_CODE_RE = re.compile(r"(`+)(?:(?!\1).)+?\1")
# Link text may wrap across lines, but not across a blank line (a new paragraph).
LINK_RE = re.compile(r"!?\[(?:[^\[\]\n]|\n(?![ \t]*\n)|\[[^\[\]]*\])*\]\(\s*<?([^)\s>]+)>?(?:\s+\"[^\"]*\")?\s*\)")
REFDEF_RE = re.compile(r"^\s{0,3}\[[^\]]+\]:\s*<?(\S+?)>?(?:\s.*)?$")
HTML_LINK_RE = re.compile(r"""<(?:a|img)\b[^>]*?\b(?:href|src)\s*=\s*["']([^"']+)["']""", re.I)
HTML_ID_RE = re.compile(r"""<[a-z]+\b[^>]*?\b(?:id|name)\s*=\s*["']([^"']+)["']""", re.I)
HEADING_RE = re.compile(r"^\s{0,3}(#{1,6})\s+(.*?)\s*#*\s*$")
SETEXT_RE = re.compile(r"^\s{0,3}(=+|-+)\s*$")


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


def fence_mask(lines: list[str]) -> list[bool]:
    """Whether each line is inside (or opens/closes) a fenced code block."""
    out, fence = [], None
    for line in lines:
        m = FENCE_RE.match(line)
        if fence:
            if m and m.group(1)[0] == fence[0] and len(m.group(1)) >= len(fence):
                fence = None
            out.append(True)
        elif m:
            fence = m.group(1)
            out.append(True)
        else:
            out.append(False)
    return out


def headings(lines: list[str]) -> list[tuple[int, str]]:
    """(line index, GitHub anchor) of each ATX heading outside code, anchors made unique as GitHub does."""
    out, seen = [], {}
    for i, (line, code) in enumerate(zip(lines, fence_mask(lines))):
        m = None if code else HEADING_RE.match(line)
        if m:
            slug = slugify(m.group(2).replace("`", ""))
            n = seen.get(slug, 0)
            seen[slug] = n + 1
            out.append((i, slug if n == 0 else f"{slug}-{n}"))
    return out


def text_hash(lines: list[str]) -> str:
    text = "\n".join(l.rstrip() for l in lines).strip("\n")
    return hashlib.sha256(text.encode("utf-8")).hexdigest()[:12]


def en_sections(text: str) -> dict[str, str]:
    """An English file's sections -> their hash: "" the text above the first heading (without the
    language switch), then each heading's anchor (its section ends at the next heading of any level)."""
    lines = text.splitlines()
    heads = headings(lines)
    out = {"": text_hash(lines[1:heads[0][0] if heads else len(lines)])}
    for k, (i, slug) in enumerate(heads):
        end = heads[k + 1][0] if k + 1 < len(heads) else len(lines)
        out[slug] = text_hash(lines[i:end])
    return out


def ru_stamps(lines: list[str]) -> list[tuple[int, int, list[tuple[int, str, str]]]]:
    """Each Russian heading: (its line index, its position, [(line index, anchor, hash)] of the stamps under it)."""
    out = []
    for pos, (i, _) in enumerate(headings(lines)):
        stamps, j = [], i + 1
        while j < len(lines) and (m := SECTION_STAMP_RE.match(lines[j].rstrip())):
            stamps.append((j, m.group("slug"), m.group("hash")))
            j += 1
        out.append((i, pos, stamps))
    return out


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


def check_stamps(en: str, ru: str, en_text: str, ru_text: str, rep: Report) -> bool:
    """Errors for missing or malformed stamps; one warning listing the stale sections. True when stale."""
    want = en_sections(en_text)
    lines = ru_text.splitlines()
    stale: list[str] = []
    first_line = None
    m = STAMP_RE.match(first_lines(ru_text, 2)[1])
    if not m or m.group("src") != Path(en).name:
        rep.error(ru, f"second line must be <!-- source: {Path(en).name} sha256:<12 hex> -->", 2)
        return False
    if m.group("hash") != want[""]:
        stale.append("the introduction")
        first_line = 2
    named = {""}
    for i, _, stamps in ru_stamps(lines):
        if not stamps:
            rep.error(ru, "a heading must be followed by <!-- source: #<anchor> sha256:<12 hex> --> "
                          f"(the {Path(en).name} section it translates; tools/docs_i18n_check.py --stamp {ru})", i + 1)
        for j, slug, h in stamps:
            named.add(slug)
            if want.get(slug) != h:
                stale.append(f"#{slug}" + ("" if slug in want else f" (no longer in {Path(en).name})"))
                first_line = first_line or j + 1
    stale += [f"#{s} (untranslated)" for s in want if s not in named]
    if stale:
        shown = ", ".join(stale[:8]) + (f" and {len(stale) - 8} more" if len(stale) > 8 else "")
        rep.warning(ru, f"translation may be stale: {en} changed in {shown}; update {ru}, then run "
                        f"tools/docs_i18n_check.py --stamp {ru} --only '#<anchor>' ... for what you translated",
                    first_line)
    return bool(stale)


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
        if check_stamps(en, ru, en_text, ru_text, rep):
            stale.append(ru)
        check_links(root, en, en_text, rep, cache)
        check_links(root, ru, ru_text, rep, cache)

    rep.pairs = pairs  # type: ignore[attr-defined]
    rep.stale = stale  # type: ignore[attr-defined]
    rep.untranslated = untranslated  # type: ignore[attr-defined]
    return rep


def stamp_text(en_text: str, ru_text: str, only: set[str] | None = None, en_name: str = "") -> tuple[str, list[str]]:
    """`ru_text` with its stamps set to `en_text`'s sections (all, or the anchors in `only`; "" the
    introduction); a heading without a usable stamp is paired with the English heading at its position
    when both files have as many headings. Returns the text and the problems (headings left unpaired)."""
    want = en_sections(en_text)
    en_heads = [s for _, s in headings(en_text.splitlines())]
    lines = ru_text.splitlines(keepends=True)
    plain = [l.rstrip("\n") for l in lines]
    problems = []

    def line(slug: str) -> str:
        return f"<!-- source: #{slug} sha256:{want[slug]} -->\n"

    heads = ru_stamps(plain)
    # Edit from the end: the line numbers of the headings above stay valid.
    for i, pos, stamps in reversed(heads):
        if any(s in want for _, s, _ in stamps):
            for j, s, _ in reversed(stamps):
                if s not in want:
                    if only is None:
                        del lines[j]
                elif only is None or s in only:
                    lines[j] = line(s)
            continue
        if len(heads) != len(en_heads):
            problems.append(f"line {i + 1}: {plain[i].strip()!r} has no stamp of a section {en_name or 'the source'} "
                            "has, and the files' headings differ in number: add "
                            "<!-- source: #<anchor> sha256:000000000000 --> under it, then stamp again")
            continue
        slug = en_heads[pos]
        if only is not None and slug not in only:
            continue
        for j, _, _ in reversed(stamps):
            del lines[j]
        lines.insert(i + 1, line(slug))
    intro = f"<!-- source: {en_name} sha256:{want['']} -->\n"
    if len(plain) > 1 and STAMP_RE.match(plain[1]):
        if only is None or "" in only:
            lines[1] = intro
    else:
        lines.insert(1, intro)
    return "".join(lines), problems


def stamp(root: Path, paths: list[str], only: list[str] | None = None) -> int:
    rc = 0
    wanted = None if only is None else {s.lstrip("#") for s in only}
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
        before = ru.read_text(encoding="utf-8")
        text, problems = stamp_text(en.read_text(encoding="utf-8"), before, wanted, en.name)
        for problem in problems:
            print(f"{p}: {problem}", file=sys.stderr)
            rc = 1
        ru.write_text(text, encoding="utf-8")
        changed = sum(1 for l in difflib.ndiff(before.splitlines(), text.splitlines()) if l.startswith("+ "))
        print(f"{p}: stamped from {en.name} ({changed} stamp line{'' if changed == 1 else 's'} written)")
    return rc


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--root", type=Path, default=ROOT)
    ap.add_argument("--stamp", nargs="+", metavar="FILE.ru.md",
                    help="stamp these translations' sections as translated from the current source")
    ap.add_argument("--only", nargs="+", metavar="#ANCHOR",
                    help="with --stamp: only these English sections (# alone: the introduction)")
    ap.add_argument("--list-untranslated", action="store_true",
                    help="list English files outside the scope that have no translation")
    args = ap.parse_args(argv)
    root = args.root.resolve()
    if args.stamp:
        return stamp(root, args.stamp, args.only)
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
