import importlib.util
import contextlib
import io
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock


spec = importlib.util.spec_from_file_location("size_report", Path(__file__).with_name("size-report.py"))
report = importlib.util.module_from_spec(spec)
spec.loader.exec_module(report)


class SizeReportTests(unittest.TestCase):
    def test_noload_flash_is_not_an_image_but_bss_is_still_ram(self):
        text = """
  0 .flash.appdesc 00000100 3c000000 3c000000 00001000 2**4
                  CONTENTS, ALLOC, LOAD, READONLY, DATA
  1 .flash.rodata 00000008 3c000100 3c000100 00001100 2**4
                  CONTENTS, ALLOC, LOAD, DATA
  2 .flash.rodata_noload 00000020 3c000108 3c000108 00001108 2**0
                  ALLOC, READONLY
  3 .dram0.bss 00000010 3fc00000 3fc00000 00001108 2**3
                  ALLOC
  4 .iram0.text_end 00000004 40300000 40300000 00001108 2**0
                  ALLOC
  5 .debug_info 00001000 00000000 00000000 00001108 2**0
                  CONTENTS, READONLY, DEBUGGING, OCTETS
"""
        sections = report.parse_sections(text)
        self.assertEqual(sum(e - s for s, e, _, _, load in sections if load), 264)
        self.assertEqual({name for _, _, _, name, _ in sections},
                         {".flash.appdesc", ".flash.rodata", ".dram0.bss", ".iram0.text_end"})
        self.assertIn((0x3FC00000, 0x3FC00010, "DRAM bss", ".dram0.bss", False), sections)

    def test_partial_overlaps_keep_the_original_covered_end(self):
        symbols = [
            (10, 10, "a", "flash code", True, ".flash.text"),
            (15, 10, "b", "flash code", True, ".flash.text"),
            (22, 5, "c", "flash code", True, ".flash.text"),
            (10, 10, "alias", "flash code", True, ".flash.text"),
        ]
        counted = list(report.accounted_symbols(symbols))
        self.assertEqual(sum(row[0] for row in counted), 17)
        self.assertEqual(next(row[0] for row in counted if row[1] == "c"), 2)

    def test_the_chip_comes_from_the_build_then_the_nm(self):
        self.assertEqual(report.chip_of("IDF_TARGET:STRING=esp32\nOTHER:BOOL=ON\n", "xtensa-esp32s3-elf-nm"), "esp32")
        self.assertEqual(report.chip_of("", "/x/bin/xtensa-esp32-elf-nm"), "esp32")
        self.assertEqual(report.chip_of("", "riscv32-esp32s31-elf-nm"), "esp32s31")
        self.assertEqual(report.chip_of("", "nm"), "esp32s3")

    def test_compare_lists_bytes_headroom_and_the_owners_that_moved(self):
        base = {"zrh-lite": report.record("zrh-lite", 2_800_000, 2_949_120, 0,
                                          {"rust hub_app": 900_000, "rust core": 120_000, "esp_common": 7_800}, "esp32"),
                "tbr-hub-4mb": report.record("tbr-hub-4mb", 3_000_000, 3_014_656, 65_536, {"rust std": 10}, "esp32s3")}
        head = {"zrh-lite": report.record("zrh-lite", 2_740_000, 2_949_120, 0,
                                          {"rust hub_app": 880_000, "rust core": 120_000, "esp_common": 100,
                                           "rust hub_core": 300}, "esp32"),
                "tbr-hub-4mb": report.record("tbr-hub-4mb", 2_960_000, 3_014_656, 65_536, {"rust std": 10}, "esp32s3"),
                "zrh-new": report.record("zrh-new", 1_000, 6_291_456, 0, {}, "esp32")}
        md = report.compare(base, head, owners=2, base_label="main")
        self.assertIn("| zrh-lite | 2,800,000 | 2,740,000 | -60,000 | 2,949,120 | 0 | 209,120 | 209,120 |", md)
        # Below its reserve: the margin in bold.
        self.assertIn("| tbr-hub-4mb | 3,000,000 | 2,960,000 | -40,000 | 3,014,656 | 65,536 | 54,656 | **-10,880** |", md)
        self.assertIn("| zrh-new | — | 1,000 |  | 6,291,456 | 0 | 6,290,456 | 6,290,456 |", md)
        # The two largest owner changes, unchanged owners left out.
        self.assertIn("| rust hub_app | 900,000 | 880,000 | -20,000 |", md)
        self.assertIn("| esp_common | 7,800 | 100 | -7,700 |", md)
        self.assertNotIn("rust hub_core", md)
        self.assertNotIn("tbr-hub-4mb: owners", md)

    def test_compare_without_a_base_or_a_head_image(self):
        r = report.record("zrh-gw90", 2_000_000, 6_291_456, 0, {"rust hub_app": 1}, "esp32")
        md = report.compare({}, {"zrh-gw90": r}, base_label="main")
        self.assertIn("| zrh-gw90 | — | 2,000,000 |", md)
        self.assertIn("No size records of main", md)
        self.assertIn("| zrh-gw90 | 2,000,000 | (not built) |", report.compare({"zrh-gw90": r}, {"zrh-lite": r | {"image": "zrh-lite"}}))

    def test_an_image_with_little_room_begins_the_summary_with_a_warning(self):
        head = {n: report.record(n, 3_014_656 - left, 3_014_656, 0, {}, "esp32s3", 32_768)
                for n, left in [("tbr-hub-4mb", 32_767), ("tbr-hub-4mb-opi", 32_768)]}
        md = report.compare({}, head)
        self.assertIn("> **tbr-hub-4mb** has 32,767 B left in its slot, less than 32,768 B.", md)
        self.assertNotIn("**tbr-hub-4mb-opi**", md)
        self.assertLess(md.index("[!WARNING]"), md.index("| Image |"))

    def test_the_size_without_short_calls_is_shown_and_warns_when_it_no_longer_fits(self):
        r = report.record("tbr-hub-4mb", 900, 1000, 32, {}, "esp32s3", long_calls=990)
        out = report.compare({}, {"tbr-hub-4mb": r})
        self.assertIn("Without short calls (`ZRH_SHORT_CALLS=0`): tbr-hub-4mb 990 B, 10 B left in the slot.", out)
        self.assertNotIn("WARNING", out)
        out = report.compare({}, {"tbr-hub-4mb": {**r, "long_calls": 1010}})
        self.assertIn("> **tbr-hub-4mb** does not fit its slot without short calls (10 B too large)", out)

    def test_the_growth_gate_is_for_images_of_4_mb_flash(self):
        def records(more):
            return {n: report.record(n, 2_900_000 + more, slot, 0, {}, "esp32s3")
                    for n, slot in [("tbr-hub-4mb", 3_014_656), ("zrh-lite", 2_949_120), ("tbr-hub-8mb", 4_194_304)]}
        base = records(0)
        self.assertEqual(report.grown(base, records(4096)), [])
        self.assertEqual(report.grown(base, records(4097)), [("tbr-hub-4mb", 4097, 110_559), ("zrh-lite", 4097, 45_023)])
        self.assertEqual(report.grown({}, records(9000)), [], "a new image")
        self.assertEqual(report.grown(records(9000), base), [], "smaller")
        with tempfile.TemporaryDirectory(dir=Path(__file__).parent) as d:
            for name, r in (("base", base), ("head", records(4097))):
                Path(d, name).mkdir()
                for n, x in r.items():
                    Path(d, name, f"{n}.json").write_text(json.dumps(x))
            for args, code in ((("base", "head"), 1), (("head", "base"), 0)):
                argv = ["size-report.py", "--growth-gate", *(str(Path(d, x)) for x in args)]
                with mock.patch.object(sys, "argv", argv), contextlib.redirect_stdout(io.StringIO()) as out:
                    self.assertEqual(report.main(), code)
                self.assertEqual("tbr-hub-4mb: 4,097 B more" in out.getvalue(), code == 1)

    def test_records_round_trip_through_a_directory(self):
        with tempfile.TemporaryDirectory(dir=Path(__file__).parent) as d:
            r = report.record("zrh-lite", 5, 10, 0, {"a": 1, "b": 0}, "esp32")
            self.assertEqual(r["owners"], {"a": 1})
            (Path(d) / "zrh-lite.json").write_text(json.dumps(r))
            (Path(d) / "junk.json").write_text("not json")
            self.assertEqual(report.load_records(d), {"zrh-lite": r})
            self.assertEqual(report.load_records(None), {})

    def test_saved_owners_stand_in_for_the_build_dir(self):
        # A build dir with one component archive and a fake `nm` that lists one symbol per archive.
        with tempfile.TemporaryDirectory(dir=Path(__file__).parent) as d:
            build = Path(d, "build")
            (build / "esp-idf" / "esp-mqtt").mkdir(parents=True)
            (build / "esp-idf" / "esp-mqtt" / "libesp-mqtt.a").write_bytes(b"!<arch>\n")
            (build / "CMakeCache.txt").write_text("IDF_TARGET:STRING=esp32s3\n")
            nm = Path(d, "xtensa-esp32s3-elf-nm")
            nm.write_text("#!/bin/sh\necho '00000000 T esp_mqtt_client_init'\n")
            nm.chmod(0o755)
            out = Path(d, "owners.json")
            with mock.patch.object(report, "NM", str(nm)), mock.patch.object(sys, "argv", ["size-report.py", "--save-owners", str(out), str(build)]):
                self.assertEqual(report.main(), 0)
            self.assertEqual(report.load_owners(out), ("esp32s3", {"esp_mqtt_client_init": "esp-mqtt"}))


if __name__ == "__main__":
    unittest.main()
