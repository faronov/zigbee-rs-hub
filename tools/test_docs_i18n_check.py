"""Tests of tools/docs_i18n_check.py (the EN/RU documentation pairs)."""

import importlib.util
import tempfile
import unittest
from pathlib import Path

TOOLS = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("docs_i18n_check", TOOLS / "docs_i18n_check.py")
check_mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check_mod)


class DocsI18nCheckTest(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.root = Path(self._tmp.name).resolve()
        self.addCleanup(self._tmp.cleanup)

    def write(self, rel, text):
        path = self.root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")

    def pair(self, en_body="# Guide\n\nSee [setup](#setup).\n\n## Setup\n",
             ru_body="# Руководство\n\nСм. [настройку](#настройка-без-сети).\n\n## Настройка без сети\n"):
        self.write("docs/guide.md", "**English** | [Русский](guide.ru.md)\n\n" + en_body)
        self.write("docs/guide.ru.md", "[English](guide.md) | **Русский**\n"
                   "<!-- source: guide.md sha256:000000000000 -->\n\n" + ru_body)
        check_mod.stamp(self.root, [str(self.root / "docs/guide.ru.md")])

    def run_check(self):
        return check_mod.check(self.root)

    def test_stamped_pair_with_cyrillic_anchor_passes(self):
        self.pair()
        rep = self.run_check()
        self.assertEqual(rep.errors, [])
        self.assertEqual(rep.warnings, [])
        self.assertEqual(rep.pairs, ["docs/guide.md"])

    def test_changed_source_is_a_warning_until_restamped(self):
        self.pair()
        with open(self.root / "docs/guide.md", "a", encoding="utf-8") as f:
            f.write("\nMore.\n")
        rep = self.run_check()
        self.assertEqual(rep.errors, [])
        self.assertEqual(rep.stale, ["docs/guide.ru.md"])
        check_mod.stamp(self.root, [str(self.root / "docs/guide.ru.md")])
        self.assertEqual(self.run_check().warnings, [])

    def test_scope_orphan_switch_and_links_are_errors(self):
        self.pair(ru_body="# Руководство\n\n[нет](missing.ru.md), [якорь](#setup)\n")
        self.write("docs/i18n-scope.txt", "docs/needed.md\n")
        self.write("docs/needed.md", "# Needed\n")
        self.write("docs/orphan.ru.md", "[English](orphan.md) | **Русский**\n")
        self.write("docs/half.md", "**English** | [Русский](half.ru.md)\n")
        errors = "\n".join(self.run_check().errors)
        self.assertIn("docs/needed.md: no translation", errors)
        self.assertIn("docs/orphan.ru.md: translation without its source", errors)
        self.assertIn("docs/half.md: the language switch links half.ru.md", errors)
        self.assertIn("broken link: missing.ru.md", errors)
        self.assertIn("broken anchor: #setup", errors)

    def test_wrapped_link_is_checked_on_its_line(self):
        self.pair(en_body="# Guide\n\nSee [the setup\nsection](#nowhere) and\n[the other\n\nparagraph](#nowhere).\n")
        errors = self.run_check().errors
        self.assertEqual(len(errors), 1, errors)
        self.assertIn("docs/guide.md:6: broken anchor: #nowhere", errors[0])

    def test_russian_link_to_english_with_a_pair_is_a_warning(self):
        self.pair(ru_body="# Руководство\n\n[Другое](other.md), [только английский](solo.md)\n")
        self.write("docs/other.md", "**English** | [Русский](other.ru.md)\n")
        self.write("docs/other.ru.md", "[English](other.md) | **Русский**\n")
        check_mod.stamp(self.root, [str(self.root / "docs/other.ru.md")])
        self.write("docs/solo.md", "# Solo\n")
        rep = self.run_check()
        self.assertEqual(rep.errors, [])
        self.assertEqual(len(rep.warnings), 1, rep.warnings)
        self.assertIn("docs/guide.ru.md:6: links the English other.md although other.ru.md exists", rep.warnings[0])

    def test_bad_header_lines_and_exclusions(self):
        self.write("docs/guide.md", "# Guide\n")
        self.write("docs/guide.ru.md", "# Руководство\n")
        self.write("docs/i18n-exclude.txt", "CHANGELOG.md\n")
        self.write("CHANGELOG.md", "**English** | [Русский](CHANGELOG.ru.md)\n")
        errors = "\n".join(self.run_check().errors)
        self.assertIn("docs/guide.md:1: first line must be the language switch", errors)
        self.assertIn("docs/guide.ru.md:1: first line must be the language switch", errors)
        self.assertIn("docs/guide.ru.md:2: second line must be <!-- source: guide.md", errors)
        self.assertNotIn("CHANGELOG", errors)


if __name__ == "__main__":
    unittest.main()
