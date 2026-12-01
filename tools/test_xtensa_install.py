import os
from pathlib import Path
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parent.parent
INSTALL = ROOT / ".github/actions/xtensa-toolchain/install.sh"


class XtensaInstallChecksumTests(unittest.TestCase):
    """install.sh unpacks espup and ldproxy only when their zips match the pinned SHA-256."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        bindir = self.root / "bin"
        bindir.mkdir()
        self.calls = self.root / "curl.log"
        # Every download "succeeds" with a file that is not the release zip.
        curl = bindir / "curl"
        curl.write_text(
            """#!/usr/bin/env python3
import os, sys
args = sys.argv[1:]
with open(os.environ["CURL_LOG"], "a") as log:
    log.write(args[-1] + "\\n")
open(args[args.index("-o") + 1], "w").write("not the release zip")
"""
        )
        curl.chmod(0o755)
        self.home = self.root / "home"
        self.env = {
            **os.environ,
            "PATH": str(bindir) + os.pathsep + os.environ["PATH"],
            "CURL_LOG": str(self.calls),
            "HOME": str(self.home),
            "RUNNER_TEMP": str(self.root),
            "HOST": "x86_64-unknown-linux-gnu",
            "ESPUP_VERSION": "0.19.0",
            "LDPROXY_VERSION": "0.3.2",
            "TOOLCHAIN_VERSION": "1.90.0.0",
            "TARGETS": "esp32,esp32s3",
        }

    def run_install(self, **env):
        return subprocess.run(["bash", str(INSTALL)], env={**self.env, **env}, capture_output=True, text=True)

    def test_mismatch_fails_before_unpacking(self):
        result = self.run_install()
        self.assertEqual(result.returncode, 1)
        self.assertIn("::error::ldproxy: SHA-256 mismatch", result.stdout)
        self.assertIn(
            "pinned fb7792b951ef5540bea3d840b6f38545dc202f78fcd73009d384c14c3f0a1ad2", result.stdout
        )
        # Not retried, nothing unpacked, espup not fetched.
        self.assertEqual(len(self.calls.read_text().splitlines()), 1)
        self.assertEqual(list((self.home / ".cargo/bin").iterdir()), [])

    def test_unpinned_version_fails_before_downloading(self):
        result = self.run_install(ESPUP_VERSION="0.20.0")
        self.assertEqual(result.returncode, 1)
        self.assertIn("::error::no pinned SHA-256 for espup 0.20.0 (x86_64-unknown-linux-gnu)", result.stdout)
        self.assertFalse(self.calls.exists())


if __name__ == "__main__":
    unittest.main()
