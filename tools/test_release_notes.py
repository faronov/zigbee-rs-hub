import importlib.util
from pathlib import Path
import unittest

spec = importlib.util.spec_from_file_location("release_notes", Path(__file__).resolve().parent / "release-notes.py")
release_notes = importlib.util.module_from_spec(spec)
spec.loader.exec_module(release_notes)

CHANGELOG = """# Changelog

Intro text.

## 0.4.0-rc.1

Release candidate notes.

## [0.3.0] - 2026-11-25

### What's new

- Crash fix ([guide](docs/linux.md), [#1](https://github.com/faronov/zigbee-rs-hub/pull/1)).

## 0.2.0

Old.
"""
MANIFEST = {"version": "0.3.0", "tag": "hub-v0.3.0"}


class NotesTests(unittest.TestCase):
    def test_section_of_the_version_and_of_the_base_version_for_a_prerelease(self):
        section = release_notes.changelog_section
        self.assertTrue(section(CHANGELOG, "0.3.0").startswith("### What's new\n\n- Crash fix"))
        self.assertEqual(section(CHANGELOG, "0.3.0-rc.2"), section(CHANGELOG, "0.3.0"))
        self.assertEqual(section(CHANGELOG, "0.4.0-rc.1"), "Release candidate notes.")
        self.assertIsNone(section(CHANGELOG, "0.4.0"))
        self.assertIsNone(section(CHANGELOG, "0.3"))

    def test_a_tagged_release_needs_its_section(self):
        with self.assertRaisesRegex(release_notes.NotesError, "no section for 0.3.0"):
            release_notes.notes(MANIFEST, "## 0.2.0\n\nOld.\n", require=True)
        self.assertTrue(release_notes.notes(MANIFEST, None, require=False).startswith("## Install"))

    def test_the_section_the_install_block_and_the_link_nothing_else(self):
        text = release_notes.notes(MANIFEST, CHANGELOG, require=True, previous="hub-v0.2.0")
        repo = release_notes.REPO
        self.assertEqual(text, (
            f"## What's new\n\n- Crash fix ([guide]({repo}/blob/hub-v0.3.0/docs/linux.md), [#1]({repo}/pull/1)).\n\n"
            + release_notes.INSTALL + f"\n[All changes in detail]({repo}/compare/hub-v0.2.0...hub-v0.3.0)\n"))

    def test_a_development_build_says_first_that_it_is_unsigned(self):
        text = release_notes.notes({**MANIFEST, "signature": "unsigned"}, CHANGELOG, require=True)
        self.assertTrue(text.startswith("**Development build, unsigned.**"))
        self.assertIn(f"{release_notes.REPO}/commits/hub-v0.3.0", text)


if __name__ == "__main__":
    unittest.main()
