import shutil
import subprocess
import tempfile
from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parent.parent
COMPONENT = ROOT / "firmware/components/thread_exit"


@unittest.skipUnless(shutil.which("cc"), "no C compiler")
class HostTests(unittest.TestCase):
    def test_an_ended_thread_leaves_nothing(self):
        # Built under target/ (ignored), not the system's temporary directory.
        (ROOT / "target").mkdir(exist_ok=True)
        with tempfile.TemporaryDirectory(dir=ROOT / "target") as d:
            exe = Path(d) / "test_host"
            subprocess.run(["cc", "-std=gnu11", "-Wall", "-Werror", "-DTHREAD_EXIT_HOST_TEST",
                            "-I", str(COMPONENT / "test"), str(COMPONENT / "thread_exit.c"),
                            str(COMPONENT / "test/test_host.c"), "-o", str(exe)], check=True)
            done = subprocess.run([str(exe)], capture_output=True, text=True)
            self.assertEqual((done.returncode, done.stdout), (0, "ok\n"), done.stderr)
            # ESP-IDF's function alone leaks the handle: the test sees the fault.
            idf = subprocess.run([str(exe), "idf"], capture_output=True, text=True)
            self.assertEqual(idf.returncode, 1)
            self.assertIn("handles == 0", idf.stderr)


if __name__ == "__main__":
    unittest.main()
