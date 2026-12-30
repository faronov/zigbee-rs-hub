"""Tests of tools/changelog.py (the changelog fragments in changelog.d/)."""

import importlib.util
import os
import subprocess
import tempfile
import unittest
from pathlib import Path

TOOLS = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("changelog", TOOLS / "changelog.py")
changelog = importlib.util.module_from_spec(spec)
spec.loader.exec_module(changelog)

HEAD = "# Changelog\n\nUser-facing changes.\n\n"
OLD = "## 0.7.1 (2026-12-15)\n\n### Fixes\n\n- Old fix.\n"


class ChangelogTest(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.root = Path(self._tmp.name).resolve()
        self.addCleanup(self._tmp.cleanup)
        self.write("CHANGELOG.md", HEAD + OLD)

    def write(self, rel, text):
        path = self.root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")

    def git(self, *args, date=None):
        env = {**os.environ, "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@example.com",
               "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@example.com"}
        if date:
            env["GIT_AUTHOR_DATE"] = env["GIT_COMMITTER_DATE"] = date
        subprocess.run(["git", *args], cwd=self.root, env=env, check=True, capture_output=True)

    def test_valid_fragments_pass(self):
        self.write("changelog.d/README.md", "# Not a fragment\n")
        self.write("changelog.d/radio-card.md", "### Fixes\n\n- **Radio card** ([#1](https://x/1))\n")
        self.write("changelog.d/two.md", "### New\n\n- A ([a](docs/a.md))\n\n### Fixes\n\n- B ([b](docs/b.md))\n")
        self.assertEqual(changelog.check(self.root), [])

    def test_bad_fragments_fail(self):
        cases = {
            "Bad Name.md": "### Fixes\n\n- x\n",
            "no-heading.md": "- x\n",
            "unknown.md": "### Bugfixes\n\n- x\n",
            "empty.md": "### Fixes\n\n",
            "prose.md": "### Fixes\n\nSome text.\n",
            "release-heading.md": "## 0.8.0\n\n### Fixes\n\n- x\n",
            "twice.md": "### Fixes\n\n- x\n\n### Fixes\n\n- y\n",
            "spaces.md": "### Fixes\n\n- x \n",
            "no-link.md": "### Fixes\n\n- x (#1)\n",
            "second-line.md": "### Fixes\n\n- x ([#1](https://x/1))\n  More about x.\n",
            "long.md": f"### Fixes\n\n- {'word ' * 40}([#1](https://x/1))\n",
        }
        for name, text in cases.items():
            self.write(f"changelog.d/{name}", text)
        errors = changelog.check(self.root)
        self.assertEqual(len(errors), len(cases), errors)
        for name in cases:
            self.assertTrue(any(name in e for e in errors), name)

    def test_unreleased_section_in_changelog_fails(self):
        self.write("CHANGELOG.md", HEAD + "## Unreleased\n\n### Fixes\n\n- x\n\n" + OLD)
        self.assertIn("no Unreleased section", changelog.check(self.root)[0])

    def test_build_writes_the_section_newest_first_and_removes_the_fragments(self):
        self.git("init", "-q")
        self.write("changelog.d/older.md", "### Fixes\n\n- Older fix ([1](u))\n")
        self.git("add", ".")
        self.git("commit", "-qm", "older", date="2026-12-16T10:00:00")
        self.write("changelog.d/newer.md", "### Before you update\n\n- Do it ([2](u))\n\n### New\n\n- News ([2](u))\n\n### Fixes\n\n- Newer fix ([2](u))\n")
        self.git("add", ".")
        self.git("commit", "-qm", "newer", date="2026-12-17T10:00:00")
        self.write("changelog.d/README.md", "# Fragments\n")
        self.assertEqual(changelog.main(["--root", str(self.root), "build", "--version", "0.7.2",
                                         "--date", "2026-12-19"]), 0)
        self.assertEqual((self.root / "CHANGELOG.md").read_text(), HEAD + (
            "## 0.7.2 (2026-12-19)\n\n### What's new\n\n- News ([2](u))\n- Newer fix ([2](u))\n- Older fix ([1](u))\n\n"
            "### Before you update\n\n- Do it ([2](u))\n\n") + OLD)
        self.assertEqual([p.name for p in (self.root / "changelog.d").iterdir()], ["README.md"])

    def test_a_new_section_must_be_short_an_old_one_stays(self):
        def text(n):
            return f"## 0.7.12 (2027-01-10)\n\n### What's new\n\n- [x](https://a/b) {'word ' * (n - 3)}\n\n"

        old = OLD + "word " * 500
        for n, errors, warnings in ((120, 0, 0), (121, 0, 1), (150, 0, 1), (151, 1, 0)):
            self.write("CHANGELOG.md", HEAD + text(n) + old)
            e, w = changelog.lengths(self.root)
            self.assertEqual((len(e), len(w)), (errors, warnings), (n, e, w))
            self.assertEqual(len(changelog.check(self.root)), errors)

    def test_build_refuses_an_existing_version_and_keeps_the_fragments(self):
        self.write("changelog.d/fix.md", "### Fixes\n\n- x ([1](u))\n")
        self.assertEqual(changelog.main(["--root", str(self.root), "build", "--version", "0.7.1"]), 1)
        self.assertTrue((self.root / "changelog.d/fix.md").exists())
        self.assertEqual((self.root / "CHANGELOG.md").read_text(), HEAD + OLD)


if __name__ == "__main__":
    unittest.main()
