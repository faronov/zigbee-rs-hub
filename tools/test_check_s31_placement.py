import importlib.util
from pathlib import Path
import unittest

spec = importlib.util.spec_from_file_location("check_s31_placement",
                                              Path(__file__).resolve().parent / "check-s31-placement.py")
placement = importlib.util.module_from_spec(spec)
spec.loader.exec_module(placement)

READELF = """
  [ 6] .iram0.text       PROGBITS        2f000000 001000 012324 00  AX  0   0 64
  [12] .dram0.data       PROGBITS        2f012380 013380 0058b0 00  WA  0   0 16
  [14] .dram0.bss        NOBITS          2f017c30 018c30 004640 00  WA  0   0 16
  [15] .flash.text       PROGBITS        40000020 019020 28f138 00  AX  0   0  2
  [23] .ext_ram.bss      NOBITS          50000000 5ac000 025700 00  WA  0   0  8
"""


def mangled(*path: str) -> str:
    return "_ZN" + "".join(f"{len(p)}{p}" for p in path) + "17h0123456789abcdefE"


def nm(overrides=None) -> str:
    rows = {
        ("esp_idf_radio", "shared", "SHARED"): (0x2F014C34, 0x1038, "d"),
        ("esp_idf_radio", "shared", "TX_FRAME"): (0x2F015C6C, 0x80, "d"),
    }
    for i, cb in enumerate(placement.CALLBACKS):
        rows[("esp_idf_radio", "shared", cb)] = (0x2F000300 + 0x40 * i, 0x40, "t")
    for i, slot in enumerate(placement.SLOTS):
        rows[("zrh_s31hub", "ncp", "stack", slot)] = (0x50000000 + 0x1000 * i, 0x100, "b")
    rows.update(overrides or {})
    return "\n".join(f"{a:08x} {n:08x} {k} {mangled(*p)}" for p, (a, n, k) in rows.items())


CLEAN = """
2f000300:\tlui\ts1,0x2f015
2f000304:\taddi\ts1,s1,-972 # 2f014c34 <_ZN13esp_idf_radio6shared6SHARED17h0E>
2f000308:\taddi\ta1,a1,28 # 101c <CSR_UINTSTATUS+0x36b>
2f00030c:\tbeqz\ta0,2f000310 <_ZN13esp_idf_radio6shared10on_rx_done17h0E+0x10>
2f000310:\tjalr\t-1834(ra) # 4028ecaa <esp_ieee802154_receive_handle_done>
2f000314:\tjalr\t1024(ra) # 2f002f0c <esp_timer_start_once>
"""


class PlacementTests(unittest.TestCase):
    def run_check(self, syms_text, listing=CLEAN):
        # The listing is on_rx_done's (the first callback, at 0x2f000300).
        return placement.check(placement.sections(READELF), placement.symbols(syms_text),
                               lambda a, b: listing if a == 0x2F000300 else "")

    def test_demangles_legacy_paths(self):
        self.assertEqual(placement.demangle_path(mangled("zrh_s31hub", "ncp", "stack", "APP")),
                         ["zrh_s31hub", "ncp", "stack", "APP"])
        self.assertEqual(placement.demangle_path("esp_ieee802154_receive_handle_done"), [])

    def test_the_image_layout_passes_and_is_reported(self):
        problems, report = self.run_check(nm())
        self.assertEqual(problems, [])
        self.assertEqual(len(report), len(placement.CALLBACKS) + len(placement.RADIO_DATA) + len(placement.SLOTS))

    def test_misplacement_and_foreign_references_fail(self):
        cases = [
            ({("esp_idf_radio", "shared", "on_tx_done"): (0x40001000, 0x20, "t")}, CLEAN, "not in .iram0.text"),
            ({("esp_idf_radio", "shared", "SHARED"): (0x50020000, 0x100, "b")}, CLEAN, "not in .dram0"),
            ({("zrh_s31hub", "ncp", "stack", "DEVICE"): (0x2F018000, 0x100, "b")}, CLEAN, "not in .ext_ram.bss"),
            ({}, CLEAN + "2f000314:\tjalr\t0(ra) # 40001234 <memcpy>\n", "references memcpy"),
            ({}, CLEAN + "2f000318:\taddi\ta0,a0,0 # 50000000 <_ZN3ncp5stack3APP>\n", "references"),
            ({}, CLEAN.replace("2f002f0c <esp_timer_start_once>", "40012f0c <esp_timer_start_once>"),
             "esp_timer_start_once at 0x40012f0c: not in .iram0.text"),
        ]
        for overrides, listing, why in cases:
            with self.subTest(why=why):
                problems, _ = self.run_check(nm(overrides), listing)
                self.assertTrue(any(why in p for p in problems), problems)

    def test_the_chip_map_decides_the_regions(self):
        # The S31 image's sections are outside the ESP32-C5's internal SRAM.
        problems, _ = placement.check(placement.sections(READELF), placement.symbols(nm()),
                                      lambda a, b: CLEAN if a == 0x2F000300 else "", *placement.MAPS["esp32c5"])
        self.assertTrue(any(".iram0.text 0x2f000000" in p and "internal SRAM" in p for p in problems), problems)
        self.assertTrue(any(".ext_ram.bss" in p and "PSRAM" in p for p in problems), problems)

    def test_a_missing_symbol_fails(self):
        text = "\n".join(l for l in nm().splitlines() if "8TX_FRAME" not in l)
        problems, _ = self.run_check(text)
        self.assertTrue(any("TX_FRAME: not found" in p for p in problems), problems)


if __name__ == "__main__":
    unittest.main()
