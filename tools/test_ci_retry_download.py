import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parent.parent


class CiRetryDownloadTests(unittest.TestCase):
    """tools/ci-retry-download.sh runs a build again only when it failed on a download."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        (self.root / "tools").mkdir()
        self.script = self.root / "tools/ci-retry-download.sh"
        shutil.copyfile(ROOT / "tools/ci-retry-download.sh", self.script)
        self.dist = self.root / ".embuild/espressif/dist"
        self.dist.mkdir(parents=True)
        self.runs = self.root / "runs"
        # A build whose n-th run prints OUT_n and exits with CODE_n.
        self.build = self.root / "build"
        self.build.write_text(
            """#!/usr/bin/env python3
import os, pathlib, sys
runs = pathlib.Path(os.environ["RUNS"])
n = int(runs.read_text()) + 1 if runs.exists() else 1
runs.write_text(str(n))
print("mirror=" + os.environ.get("IDF_GITHUB_ASSETS", ""))
print(os.environ[f"OUT_{n}"])
sys.exit(int(os.environ[f"CODE_{n}"]))
"""
        )
        self.build.chmod(0o755)

    def run_script(self, *outcomes):
        env = {**os.environ, "RUNS": str(self.runs), "CI_DOWNLOAD_RETRY_DELAY": "0", "RUNNER_TEMP": str(self.root)}
        env.pop("IDF_GITHUB_ASSETS", None)
        for n, (code, out) in enumerate(outcomes, 1):
            env[f"OUT_{n}"], env[f"CODE_{n}"] = out, str(code)
        result = subprocess.run(["bash", str(self.script), str(self.build)], env=env, capture_output=True, text=True)
        return result, int(self.runs.read_text())

    def test_download_failure_retried_from_the_mirror_without_partial_downloads(self):
        partial = self.dist / "ninja-linux-v1.12.1.zip.tmp"
        partial.write_text("")
        result, runs = self.run_script(
            (101, "WARNING: Download failure: HTTP Error 618: jwt:expired"), (0, "Finished")
        )
        self.assertEqual((result.returncode, runs), (0, 2))
        self.assertFalse(partial.exists())
        self.assertIn("mirror=\n", result.stdout)
        self.assertIn("mirror=dl.espressif.com/github_assets", result.stdout)

    def test_gives_up_after_two_retries(self):
        failure = (101, "ERROR: Failed to download, and retry count has expired")
        result, runs = self.run_script(failure, failure, failure, (0, ""))
        self.assertEqual((result.returncode, runs), (101, 3))

    def test_compile_error_not_retried(self):
        result, runs = self.run_script((101, "error[E0308]: mismatched types"), (0, ""))
        self.assertEqual((result.returncode, runs), (101, 1))


if __name__ == "__main__":
    unittest.main()
