"""tools/precheck and the CI jobs' scripts (tools/ci/<job>.sh): ci.yml runs
each step of a job's script, in the script's order, so the local check runs
what CI runs (docs/ci.md)."""

import importlib.machinery
import importlib.util
import os
from pathlib import Path
import re
import subprocess
import sys
import unittest

TOOLS = Path(__file__).resolve().parent
ROOT = TOOLS.parent
loader = importlib.machinery.SourceFileLoader("precheck", str(TOOLS / "precheck"))
spec = importlib.util.spec_from_loader("precheck", loader)
precheck = importlib.util.module_from_spec(spec)
sys.modules["precheck"] = precheck
loader.exec_module(precheck)

CI = (ROOT / ".github/workflows/ci.yml").read_text()
# Runner setup a job keeps in ci.yml (no command of the job's own).
SETUP = ("sudo apt-get install -y --no-install-recommends ccache", "releases/download/$WASMTIME_VERSION",
         'echo "version=$(rustc -V', "rustup toolchain install && rustc --version")
# Jobs about the run itself (the selection, main's issue, the size comparison).
NOT_SCRIPTED = {"changes", "main-report", "size-summary"}


def job_texts() -> dict[str, str]:
    body = CI.split("\njobs:\n", 1)[1]
    parts = re.split(r"\n(?=  [a-z0-9-]+:\n)", "\n" + body)
    return {m.group(1): p for p in parts if (m := re.match(r"\n?  ([a-z0-9-]+):\n", p))}


def steps_of(script: Path, **env) -> list[str]:
    out = subprocess.run(["bash", str(script), "--list"], capture_output=True, text=True, check=True,
                         env={**os.environ, **env}).stdout
    return out.splitlines()


class Scripts(unittest.TestCase):
    def test_ci_runs_every_step_of_its_script_in_order(self):
        jobs = job_texts()
        scripted = {p.stem for p in (ROOT / "tools/ci").glob("*.sh")} - {"lib"}
        self.assertEqual(scripted, set(jobs) - NOT_SCRIPTED)
        for job in sorted(scripted):
            text = jobs[job]
            calls = re.findall(rf"run: tools/ci/{job}\.sh ([a-z0-9-]+)$", text, re.M)
            listed = steps_of(ROOT / f"tools/ci/{job}.sh")
            self.assertEqual(calls, [s.split()[0] for s in listed], job)
            # A step ci.yml runs after a failure (if: always()) is one the script marks so.
            always = re.findall(rf"if: always\(\)\n\s+run: tools/ci/{job}\.sh ([a-z0-9-]+)$", text, re.M)
            self.assertEqual(always, [s.split()[0] for s in listed if s.endswith(" always")], job)

    def test_a_jobs_commands_are_in_its_script(self):
        for job, text in job_texts().items():
            if job in NOT_SCRIPTED:
                continue
            for run in re.findall(r"^\s+(?:- )?run: (.*(?:\n\s{10,}.*)*)", text, re.M):
                if run.startswith(f"tools/ci/{job}.sh "):
                    continue
                with self.subTest(job=job, run=run[:60]):
                    self.assertTrue(any(s in run for s in SETUP), "a command outside tools/ci")

    def test_a_step_skips_locally_what_ci_must_run(self):
        # Exit 77 (skipped) without CI; in CI the same step is done (not for this
        # matrix entry) or fails (a missing tool), never skipped.
        script = ROOT / "tools/ci/linux-cross.sh"
        env = {k: v for k, v in os.environ.items() if k != "CI"}
        run = lambda **e: subprocess.run(["bash", str(script), "smoke-qemu"], env={**env, **e},  # noqa: E731
                                         capture_output=True, text=True).returncode
        self.assertEqual(run(ARCH="mips"), 77)
        self.assertEqual(run(ARCH="mips", CI="true"), 0)
        if os.uname().sysname != "Linux":
            self.assertEqual(run(ARCH="aarch64"), 77)
            self.assertEqual(run(ARCH="aarch64", CI="true"), 1)
        self.assertEqual(subprocess.run(["bash", str(script), "no-such-step"], env=env,
                                        capture_output=True).returncode, 2)


class Jobs(unittest.TestCase):
    def setUp(self):
        cc = precheck.load_ci_changes()
        scripts = {p.stem for p in (ROOT / "tools/ci").glob("*.sh")}
        self.jobs = {j.id: j for j in precheck.ci_jobs(CI, {*cc.IMAGES, cc.S31}, scripts)}
        self.cc = cc

    def test_toolchains_and_lanes_from_ci_yml(self):
        j = self.jobs
        self.assertEqual(j["host"].toolchain, "stable")
        self.assertTrue(j["miri"].toolchain.startswith("nightly-"))
        self.assertIn("miri", j["miri"].components)
        self.assertEqual((j["firmware"].toolchain, j["firmware"].lane), ("esp", "firmware"))
        self.assertIsNotNone(j["firmware"].xtensa)
        # zrh-s31hub: its crate's rust-toolchain.toml; zdef-nostd: stable and the Xtensa toolchain by name.
        self.assertIsNone(j["s31hub"].toolchain)
        self.assertEqual((j["zdef-nostd"].toolchain, j["zdef-nostd"].xtensa), ("stable", j["firmware"].xtensa))
        self.assertIn("wasm32-unknown-unknown", j["zdefc-wasm"].targets)
        self.assertEqual(j["linux-cross"].matrix_arch, ["aarch64", "armv6", "armv7", "mips", "mipsel"])
        self.assertIsNone(j["docs"].gate)
        self.assertEqual({k for k, v in j.items() if v.esp}, {"firmware", "s31hub", *(set(self.cc.IMAGES) - {"tbr"})})
        self.assertEqual({v.lane for v in j.values() if not v.esp}, {"host"})

    def test_budgets_read_from_the_hub_web_test(self):
        log = ("variant: page + modules = total of its budget (gzip, B)\n"
               "Features { dev: false, ota: true }: page 40000 + defs 9000 = 49000 of 74752\n"
               "Features { dev: true, ota: true }: page 41000 = 41000 of 75776\n")
        self.assertEqual(precheck.budgets(log), [("ota", 49000, 74752), ("dev + ota", 41000, 75776)])


if __name__ == "__main__":
    unittest.main()
