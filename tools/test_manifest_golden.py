import importlib.util
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

TOOLS = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("manifest_golden", TOOLS / "manifest-golden.py")
golden = importlib.util.module_from_spec(spec)
spec.loader.exec_module(golden)

MANIFEST = {
    "schema": 1, "version": "0.6.0", "tag": "hub-v0.6.0", "date": "2026-12-10T00:00:00Z", "commit": "ab" * 20,
    "build_id": "ab" * 8, "zrhp": {"protocol": "1.0"}, "toolchain": {},
    "components": {"zrh-safeboot (updater)": "0.2.0", "zigbee-rs": "0123456789ab"},
    "boards": [{"id": "avatto-gw90", "app_version": "zrh-gw90-0.6.0", "safeboot_version": "zrh-safeboot-0.2.0",
                "files": {"app": {"name": "zrh-gw90-0.6.0-app.bin", "size": 12345, "sha256": "0" * 64,
                                  "offset": 2097152}},
                "elf_sha256": "1" * 64, "install_steps": ["write-flash 0x0 zrh-gw90-0.6.0-full.bin"]}],
}


class GoldenTests(unittest.TestCase):
    def test_stamps_and_versions_are_normalized(self):
        n = golden.normalize(MANIFEST)
        for key in ("date", "commit", "build_id", "zrhp", "toolchain", "components"):
            self.assertNotIn(key, n)
        b = n["boards"][0]
        self.assertEqual(b["files"]["app"], {"name": "zrh-gw90-<version>-app.bin", "offset": 2097152})
        self.assertNotIn("elf_sha256", b)
        self.assertEqual((n["tag"], b["app_version"], b["safeboot_version"]),
                         ("hub-v<version>", "zrh-gw90-<version>", "zrh-safeboot-<safeboot>"))
        self.assertEqual(b["install_steps"], ["write-flash 0x0 zrh-gw90-<version>-full.bin"])
        # Another release's stamps and versions give the same snapshot.
        other = json.loads(json.dumps(MANIFEST).replace("0.6.0", "0.7.1").replace("0.2.0", "0.3.0")
                           .replace("2026-12-10", "2027-01-02").replace("12345", "23456"))
        self.assertEqual(golden.render(other), golden.render(MANIFEST))

    def test_check_passes_on_the_snapshot_and_fails_with_a_diff_otherwise(self):
        run = lambda *a: subprocess.run([sys.executable, str(TOOLS / "manifest-golden.py"), *a],
                                        capture_output=True, text=True)
        with tempfile.TemporaryDirectory() as tmp:
            m, g = Path(tmp, "release-manifest.json"), Path(tmp, "golden.json")
            m.write_text(json.dumps(MANIFEST))
            self.assertEqual(run("--write", str(m), str(g)).returncode, 0)
            self.assertEqual(run("--check", str(m), str(g)).returncode, 0)
            changed = dict(MANIFEST, boards=[dict(MANIFEST["boards"][0], id="avatto-gw91")])
            m.write_text(json.dumps(changed))
            out = run("--check", str(m), str(g))
            self.assertEqual(out.returncode, 1)
            self.assertIn('-   "id": "avatto-gw90"', out.stdout)
            self.assertIn("--write", out.stderr)

    def test_the_committed_snapshots_are_normalized(self):
        """Each tools/golden snapshot is its own normalization: no stamp, hash or version number."""
        for path in sorted((TOOLS / "golden").glob("release-manifest-*.json")):
            with self.subTest(snapshot=path.name):
                data = json.loads(path.read_text())
                self.assertEqual(golden.render(dict(data, version="<version>")), path.read_text())
                self.assertNotIn("sha256", path.read_text())
                self.assertIn("<version>", path.read_text())


if __name__ == "__main__":
    unittest.main()
