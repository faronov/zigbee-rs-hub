import importlib.util
from pathlib import Path
import unittest

spec = importlib.util.spec_from_file_location("check_iram_fn", Path(__file__).resolve().parent / "check-iram-fn.py")
check_iram_fn = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check_iram_fn)

SAFE = """
40086d24 <zrh_gateway::lines::write_with_flash_idle>:
40086d24:\t004136        \tentry\ta1, 32
40086d27:\t04ad      \tmov.n\ta10, a4
40086d29:\t0002e0        \tcallx8\ta2
40086d2c:\t0020c0        \tmemw
40086d2f:\t0569      \ts32i.n\ta6, a5, 0
40086d33:\t0003e0        \tcallx8\ta3
40086d36:\tf01d      \tretw.n

40086d38 <next>:
"""


class IramFunctionTests(unittest.TestCase):
    def test_indirect_calls_and_arguments_only_pass(self):
        self.assertEqual(check_iram_fn.check(SAFE, "write_with_flash_idle"), [])

    def test_flash_code_direct_calls_and_any_constant_fail(self):
        in_flash = SAFE.replace("40086d24 <zrh", "400d6d24 <zrh")
        call = SAFE.replace("callx8\ta3", "call8\t400d1234 <gpio_set_level>")
        load = "\tl32r\ta8, {} <x> (3ff4400c <GPIO+0xc>)\n40086d2f:"
        # A literal in IRAM (where LLVM put the first build's) and one in flash: both refused.
        iram_literal = SAFE.replace("\tmemw\n40086d2f:", load.format("40080404"))
        flash_literal = SAFE.replace("\tmemw\n40086d2f:", load.format("400d0404"))
        for listing, why in ((in_flash, "not in IRAM"), (call, "direct call"), (iram_literal, "l32r"), (flash_literal, "l32r")):
            with self.subTest(why=why):
                problems = check_iram_fn.check(listing, "write_with_flash_idle")
                self.assertTrue(any(why in p for p in problems), problems)
        self.assertEqual(check_iram_fn.check(SAFE, "missing"), ["missing: 0 functions found, expected one"])


if __name__ == "__main__":
    unittest.main()
