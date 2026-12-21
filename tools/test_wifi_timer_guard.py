import importlib.util
import shutil
import subprocess
import tempfile
from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parent.parent
COMPONENT = ROOT / "firmware/components/wifi_timer_guard"

spec = importlib.util.spec_from_file_location("check_wifi_timer_guard", ROOT / "tools/check-wifi-timer-guard.py")
check_wifi_timer_guard = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check_wifi_timer_guard)

# objdump -d of an image with the guard (zrh-gw03's layout).
GUARDED = """
Disassembly of section .iram0.text:

4008386c <timer_arm_wrapper>:
4008386c:\t004136        \tentry\ta1, 32
40083878:\t00ada5        \tcall8\t40084354 <__wrap_ets_timer_arm>
4008387b:\t000090        \tretw

40083890 <esp_coex_common_timer_arm_us_wrapper>:
40083890:\t004136        \tentry\ta1, 32
40083898:\t00ada5        \tcall8\t40084318 <__wrap_ets_timer_arm_us>
4008389b:\t000090        \tretw

40084318 <__wrap_ets_timer_arm_us>:
40084320:\t00ada5        \tcall8\t40084400 <ets_timer_arm_us>

40084354 <__wrap_ets_timer_arm>:
40084360:\t00ada5        \tcall8\t40084440 <ets_timer_arm>

40084400 <ets_timer_arm_us>:
40084440 <ets_timer_arm>:

Disassembly of section .flash.text:

400d0000 <app_main>:
"""


class CheckTests(unittest.TestCase):
    def test_guarded_image_passes(self):
        self.assertEqual(check_wifi_timer_guard.check(GUARDED), [])

    def test_unguarded_or_flash_wrapper_fails(self):
        direct = GUARDED.replace("<__wrap_ets_timer_arm>", "<ets_timer_arm>")
        missing = GUARDED.replace("<__wrap_ets_timer_arm_us>:", "<other>:")
        in_flash = GUARDED.replace("40084354 <__wrap_ets_timer_arm>:\n40084360:\t00ada5        \tcall8\t40084440 <ets_timer_arm>\n", "") \
            + "400d1000 <__wrap_ets_timer_arm>:\n"
        for listing, why in ((direct, "timer_arm_wrapper calls ets_timer_arm directly"),
                             (missing, "__wrap_ets_timer_arm_us not linked"),
                             (in_flash, "__wrap_ets_timer_arm in .flash.text")):
            with self.subTest(why=why):
                problems = check_wifi_timer_guard.check(listing)
                self.assertTrue(any(why in p for p in problems), problems)


@unittest.skipUnless(shutil.which("cc"), "no C compiler")
class HostTests(unittest.TestCase):
    def test_wrappers(self):
        # Built under target/ (ignored), not the system's temporary directory.
        (ROOT / "target").mkdir(exist_ok=True)
        with tempfile.TemporaryDirectory(dir=ROOT / "target") as d:
            exe = Path(d) / "test_host"
            subprocess.run(["cc", "-std=gnu11", "-Wall", "-Werror", "-DWIFI_TIMER_GUARD_HOST_TEST",
                            "-I", str(COMPONENT / "test"), str(COMPONENT / "wifi_timer_guard.c"),
                            str(COMPONENT / "test/test_host.c"), "-o", str(exe)], check=True)
            done = subprocess.run([str(exe)], capture_output=True, text=True)
            self.assertEqual(done.returncode, 0, done.stderr)
            self.assertEqual(done.stdout, "ok\n")


if __name__ == "__main__":
    unittest.main()
