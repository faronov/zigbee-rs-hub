"""Tests of tools/docs_i18n_check.py (the EN/RU documentation pairs)."""

import importlib.util
import subprocess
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

    def test_only_the_changed_section_is_stale(self):
        self.pair()
        ru = (self.root / "docs/guide.ru.md").read_text(encoding="utf-8")
        self.assertIn("# Руководство\n<!-- source: #guide sha256:", ru)
        self.assertIn("## Настройка без сети\n<!-- source: #setup sha256:", ru)
        with open(self.root / "docs/guide.md", "a", encoding="utf-8") as f:
            f.write("\nMore setup.\n")
        rep = self.run_check()
        self.assertEqual(rep.errors, [])
        self.assertEqual(len(rep.warnings), 1, rep.warnings)
        self.assertIn("changed in #setup;", rep.warnings[0])
        check_mod.stamp(self.root, [str(self.root / "docs/guide.ru.md")], only=["#guide"])
        self.assertEqual(self.run_check().stale, ["docs/guide.ru.md"])
        check_mod.stamp(self.root, [str(self.root / "docs/guide.ru.md")], only=["#setup"])
        self.assertEqual(self.run_check().warnings, [])

    def test_a_heading_without_stamp_is_an_error_and_a_renamed_one_stale(self):
        self.pair()
        ru = self.root / "docs/guide.ru.md"
        ru.write_text(ru.read_text(encoding="utf-8") + "\n## Ещё\n\nТекст.\n", encoding="utf-8")
        self.assertIn("a heading must be followed by <!-- source: #<anchor>", "\n".join(self.run_check().errors))
        en = self.root / "docs/guide.md"
        en.write_text(en.read_text(encoding="utf-8").replace("## Setup", "## Set up").replace("(#setup)", "(#set-up)"),
                     encoding="utf-8")
        en.write_text(en.read_text(encoding="utf-8") + "\n## More\n\nText.\n", encoding="utf-8")
        check_mod.stamp(self.root, [str(ru)], only=["#more"])
        rep = self.run_check()
        self.assertEqual(rep.errors, [])
        self.assertIn("#setup (no longer in guide.md), #set-up (untranslated)", rep.warnings[0])
        check_mod.stamp(self.root, [str(ru)])
        self.assertEqual(self.run_check().warnings, [])

    def test_translations_of_different_sections_merge_without_conflicts(self):
        en_body = "# Guide\n\nIntro.\n\n## One\n\nFirst.\n\n## Two\n\nSecond.\n"
        ru_body = "# Руководство\n\nВведение.\n\n## Один\n\nПервый.\n\n## Два\n\nВторой.\n"
        self.pair(en_body, ru_body)
        en, ru = self.root / "docs/guide.md", self.root / "docs/guide.ru.md"
        base_en, base_ru = en.read_text(encoding="utf-8"), ru.read_text(encoding="utf-8")
        branches = []
        for old_en, new_en, old_ru, new_ru in (("First.", "First, changed.", "Первый.", "Первый, изменён."),
                                               ("Second.", "Second, changed.", "Второй.", "Второй, изменён.")):
            en.write_text(base_en.replace(old_en, new_en), encoding="utf-8")
            ru.write_text(base_ru.replace(old_ru, new_ru), encoding="utf-8")
            check_mod.stamp(self.root, [str(ru)])
            branches.append((en.read_text(encoding="utf-8"), ru.read_text(encoding="utf-8")))
        for i, (base, name) in enumerate(((base_en, "en"), (base_ru, "ru"))):
            files = [self.root / f"{name}.{k}" for k in ("ours", "base", "theirs")]
            for f, text in zip(files, (branches[0][i], base, branches[1][i])):
                f.write_text(text, encoding="utf-8")
            merged = subprocess.run(["git", "merge-file", "-p", *map(str, files)], capture_output=True, text=True)
            self.assertEqual(merged.returncode, 0, merged.stdout)
            (en if name == "en" else ru).write_text(merged.stdout, encoding="utf-8")
            for f in files:
                f.unlink()
        rep = self.run_check()
        self.assertEqual((rep.errors, rep.warnings), ([], []))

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
        self.pair(en_body="# Guide\n\nSee [the setup\nsection](#nowhere) and\n[the other\n\nparagraph](#nowhere).\n",
                  ru_body="# Руководство\n")
        errors = self.run_check().errors
        self.assertEqual(len(errors), 1, errors)
        self.assertIn("docs/guide.md:6: broken anchor: #nowhere", errors[0])

    def test_russian_link_to_english_with_a_pair_is_a_warning(self):
        self.pair(en_body="# Guide\n",
                  ru_body="# Руководство\n\n[Другое](other.md), [только английский](solo.md)\n")
        self.write("docs/other.md", "**English** | [Русский](other.ru.md)\n")
        self.write("docs/other.ru.md", "[English](other.md) | **Русский**\n")
        check_mod.stamp(self.root, [str(self.root / "docs/other.ru.md")])
        self.write("docs/solo.md", "# Solo\n")
        rep = self.run_check()
        self.assertEqual(rep.errors, [])
        self.assertEqual(len(rep.warnings), 1, rep.warnings)
        self.assertIn("docs/guide.ru.md:7: links the English other.md although other.ru.md exists", rep.warnings[0])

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
