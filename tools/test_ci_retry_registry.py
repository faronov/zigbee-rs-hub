import os
from pathlib import Path
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / "tools/ci-retry-registry.sh"


class CiRetryRegistryTests(unittest.TestCase):
    """tools/ci-retry-registry.sh runs a container command again only when the registry failed."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.runs = self.root / "runs"
        # A command whose n-th run prints OUT_n (to stderr, as docker does) and exits with CODE_n.
        self.command = self.root / "command"
        self.command.write_text(
            """#!/usr/bin/env python3
import os, pathlib, sys
runs = pathlib.Path(os.environ["RUNS"])
n = int(runs.read_text()) + 1 if runs.exists() else 1
runs.write_text(str(n))
with open(str(runs) + ".args", "a") as f:
    f.write(" ".join(sys.argv[1:]) + "\\n")
print(os.environ[f"OUT_{n}"], file=sys.stderr)
sys.exit(int(os.environ[f"CODE_{n}"]))
"""
        )
        self.command.chmod(0o755)

    def run_script(self, *outcomes, args=()):
        env = {**os.environ, "RUNS": str(self.runs), "CI_REGISTRY_RETRY_DELAY": "0", "RUNNER_TEMP": str(self.root)}
        for n, (code, out) in enumerate(outcomes, 1):
            env[f"OUT_{n}"], env[f"CODE_{n}"] = out, str(code)
        result = subprocess.run(["bash", str(SCRIPT), str(self.command), *args], env=env, capture_output=True, text=True)
        return result, int(self.runs.read_text())

    def test_rate_limit_retried(self):
        result, runs = self.run_script(
            (
                1,
                "ERROR: failed to solve: alpine:3.22: failed to resolve source metadata: "
                "429 Too Many Requests: too many failed login attempts for username or IP address",
            ),
            (1, "Error response from daemon: Get \"https://example/v2/\": net/http: TLS handshake timeout"),
            (0, "Successfully built"),
        )
        self.assertEqual((result.returncode, runs), (0, 3))
        self.assertIn("retry 2 of 3", result.stdout)

    def test_gives_up_after_three_retries(self):
        failure = (1, "toomanyrequests: You have reached your unauthenticated pull rate limit")
        result, runs = self.run_script(failure, failure, failure, failure, (0, ""))
        self.assertEqual((result.returncode, runs), (1, 4))

    def test_build_retried_from_the_next_mirror(self):
        limit = (1, "failed to resolve source metadata for public.ecr.aws/...: toomanyrequests: Data limit exceeded")
        result, runs = self.run_script(limit, limit, (0, ""), args=("build", "-t", "x", "dist"))
        self.assertEqual((result.returncode, runs), (0, 3))
        self.assertEqual(
            Path(str(self.runs) + ".args").read_text().splitlines(),
            [
                "build -t x dist",
                "build --build-arg BASE_REGISTRY=mirror.gcr.io/library -t x dist",
                "build --build-arg BASE_REGISTRY=docker.io/library -t x dist",
            ],
        )

    def test_build_failure_not_retried(self):
        result, runs = self.run_script(
            (1, 'ERROR: failed to solve: process "/bin/sh -c install -d /data" did not complete successfully: exit code: 1'),
            (0, ""),
        )
        self.assertEqual((result.returncode, runs), (1, 1))


if __name__ == "__main__":
    unittest.main()
