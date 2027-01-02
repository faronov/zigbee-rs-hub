import importlib.util
import inspect
import io
import re
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest import mock

spec = importlib.util.spec_from_file_location(
    "release_images", Path(__file__).resolve().parent / "release-images.py"
)
release_images = importlib.util.module_from_spec(spec)
spec.loader.exec_module(release_images)


class BuildMarkerTests(unittest.TestCase):
    def test_marker_gives_features_psram_mode_and_core_dump_writer(self):
        image = b"\xe9junk tbr-hub-build:features=advanced,mqtt;psram=octal;coredump=flash;\0more"
        self.assertEqual(release_images.build_marker(image), (["advanced", "mqtt"], "octal", "flash"))
        image = b"tbr-hub-build:features=;psram=quad;coredump=none;"
        self.assertEqual(release_images.build_marker(image), ([], "quad", "none"))
        image = b"tbr-hub-build:features=advanced,mqtt,ota,ota-store;psram=quad;coredump=flash;"
        self.assertEqual(release_images.build_marker(image), (["advanced", "mqtt", "ota", "ota-store"], "quad", "flash"))

    def test_missing_or_conflicting_markers_are_refused(self):
        for image in [
            b"no marker",
            # A marker without the core dump writer (before it was marked).
            b"tbr-hub-build:features=mqtt;psram=quad;",
            b"tbr-hub-build:features=mqtt;psram=quad;coredump=none; tbr-hub-build:features=mqtt;psram=octal;coredump=none;",
        ]:
            with self.subTest(image=image), self.assertRaises(release_images.ReleaseError):
                release_images.build_marker(image)


def cd(spec):
    """The core dump writer an image for this board is marked with."""
    return "flash" if release_images.coredump_partition(spec) else "none"


class BuildCheckTests(unittest.TestCase):
    @staticmethod
    def board(board_id):
        return next(b for b in release_images.BOARDS if b["id"] == board_id)

    def test_board_entries_pass_their_own_check(self):
        for spec in release_images.BOARDS:
            with self.subTest(board=spec["id"]):
                release_images.check_build(spec, list(spec["features"]), spec["psram"], cd(spec))

    def test_zigbee_ota_in_every_image_its_store_in_eight_mb_only(self):
        for board_id in ["thread-br-s3-hub-4mb", "thread-br-s3-hub-4mb-opi"]:
            spec = self.board(board_id)
            self.assertIn("ota", spec["features"])
            self.assertNotIn("ota-store", spec["features"])
            # 0.4.x's JSON device records are not read on 4 MB (kept with s3_relayout.py: 0.5.0 first).
            self.assertNotIn("json-migration", spec["features"])
            for features in [["log-warn", "mqtt", "mqtt-lite", "ota", "ota-store"], ["log-warn", "mqtt", "mqtt-lite", "ota-store"]]:
                with self.subTest(board=board_id, features=features), \
                        self.assertRaisesRegex(release_images.ReleaseError, "with the OTA image store"):
                    release_images.check_build(spec, features, spec["psram"], cd(spec))
            with self.subTest(board=board_id), \
                    self.assertRaisesRegex(release_images.ReleaseError, "without Zigbee device OTA"):
                release_images.check_build(spec, ["log-warn", "mqtt", "mqtt-lite"], spec["psram"], cd(spec))
            # The 0.5.0 4 MB image (the JSON reader, no OTA) is not this one.
            with self.subTest(board=board_id), self.assertRaises(release_images.ReleaseError):
                release_images.check_build(spec, ["json-migration", "log-warn", "mqtt", "mqtt-lite"], spec["psram"], cd(spec))
        for board_id in ["thread-br-s3-hub-8mb", "thread-br-s3-hub-8mb-opi"]:
            spec = self.board(board_id)
            self.assertIn("ota", spec["features"])
            self.assertIn("ota-store", spec["features"])
            self.assertIn("json-migration", spec["features"])
            with self.subTest(board=board_id), \
                    self.assertRaisesRegex(release_images.ReleaseError, "without Zigbee device OTA"):
                release_images.check_build(spec, ["advanced", "mqtt"], spec["psram"], cd(spec))
            # Streamed images only (no store) is not the 8 MB image either.
            with self.subTest(board=board_id), \
                    self.assertRaisesRegex(release_images.ReleaseError, "without the OTA image store"):
                release_images.check_build(spec, ["advanced", "mqtt", "ota"], spec["psram"], cd(spec))

    def test_developer_edition_is_its_own_group_and_marker(self):
        dev = [b for b in release_images.BOARDS if b.get("edition") == "devtools"]
        self.assertEqual([b["id"] for b in dev], ["thread-br-s3-hub-8mb-devtools", "thread-br-s3-hub-8mb-devtools-opi"])
        std = self.board("thread-br-s3-hub-8mb")
        for spec in dev:
            # Its own web flasher entry (never offered instead of the standard image), the 8 MB layout.
            self.assertEqual(spec["size_group"], "thread-br-s3-hub-devtools")
            self.assertIn("Developer edition", spec["size_group_title"])
            self.assertEqual((spec["layout"], spec["csv"]), (std["layout"], std["csv"]))
            with self.subTest(board=spec["id"]), self.assertRaises(release_images.ReleaseError):
                # A standard 8 MB image left in the devtools target directory.
                release_images.check_build(spec, list(std["features"]), spec["psram"], cd(spec))
        with self.assertRaises(release_images.ReleaseError):
            release_images.check_build(std, list(dev[0]["features"]), std["psram"], cd(std))
        self.assertNotIn("size_group", std)

    def test_developer_edition_only_with_the_feature(self):
        with mock.patch.object(release_images, "has_feature", return_value=False):
            self.assertFalse(any(b.get("edition") for b in release_images.s3_boards()))
            self.assertEqual(len(release_images.s3_boards()), 4)
        with mock.patch.object(release_images, "has_feature", return_value=True):
            self.assertEqual(len(release_images.s3_boards()), 6)

    def test_every_released_hub_elf_is_listed_for_the_atomics_scan(self):
        with mock.patch.object(release_images, "has_feature", return_value=True):
            listed = [(chip, str(elf.relative_to(release_images.ROOT))) for chip, elf in release_images.hub_elfs(True, True)]
            # Every target directory a released S3 board reads its ELF from.
            targets = {b["target"] for b in release_images.s3_boards()}
        self.assertEqual({p.split("/")[0] for c, p in listed if c == "esp32s3"}, targets)
        self.assertEqual(len(targets), 6)
        self.assertIn(("esp32", "target-devtools/xtensa-esp32-espidf/release/zrh-donglem"), listed)
        self.assertIn(("esp32", "target/xtensa-esp32-espidf/release/zrh-donglem"), listed)
        self.assertFalse(any("bridge" in p for _, p in listed))
        with mock.patch.object(release_images, "has_feature", return_value=False):
            self.assertEqual(len(release_images.hub_elfs(True, True)), 5)
            self.assertEqual(release_images.hub_elfs(False, True), [("esp32", release_images.ROOT / "target/xtensa-esp32-espidf/release/zrh-donglem")])

    def test_core_dump_writer_only_with_its_partition(self):
        # The 8 MB table has a `coredump` partition, the 4 MB one none: its
        # images are built with firmware/hub/sdkconfig.4mb (no writer).
        for spec in release_images.BOARDS:
            want = "flash" if spec["layout"] == "safeboot-8mb" else "none"
            with self.subTest(board=spec["id"]):
                self.assertEqual(cd(spec), want)
                other = "none" if want == "flash" else "flash"
                with self.assertRaisesRegex(release_images.ReleaseError, "core dump writer"):
                    release_images.check_build(spec, list(spec["features"]), spec["psram"], other)

    def test_other_features_and_psram_mode_must_match(self):
        spec = self.board("thread-br-s3-hub-4mb")
        for features, psram in [(["mqtt", "mqtt-lite", "advanced", "ota"], "quad"), ([], "quad"), (["mqtt", "ota"], "quad"),
                                (["log-warn", "mqtt", "mqtt-lite", "ota"], "octal")]:
            with self.subTest(features=features, psram=psram), self.assertRaises(release_images.ReleaseError):
                release_images.check_build(spec, features, psram, cd(spec))


def esp_image(chip_id=0, mode=2, size_freq=0x40, min_rev=300, hash_appended=1, version=b"zrh-donglem-0.3.0"):
    """A synthetic app image: header, extended header, first segment header, esp_app_desc_t."""
    header = bytes([0xE9, 1, mode, size_freq]) + b"\0" * 4 + b"\xee" * 4 + chip_id.to_bytes(2, "little") + b"\0" \
        + min_rev.to_bytes(2, "little") + (399).to_bytes(2, "little") + b"\0" * 4 + bytes([hash_appended])
    desc = release_images.APP_DESC_MAGIC.to_bytes(4, "little") + b"\0" * 12 + version.ljust(32, b"\0")
    return header + b"\0" * 8 + desc + b"\0" * 64


class BuildTimeTests(unittest.TestCase):
    def test_build_time_and_date_of_the_app_description(self):
        image = bytearray(esp_image(version=b"tbr-bridge-0.2.6"))
        self.assertEqual(release_images.app_build_time(bytes(image)), "")
        image[32 + 80:32 + 88] = b"17:23:40"
        image[32 + 96:32 + 107] = b"Nov 26 2026"
        self.assertEqual(release_images.app_build_time(bytes(image)), "17:23:40 Nov 26 2026")


class DongleImageTests(unittest.TestCase):
    def test_sonoff_bootloader_settings_pass(self):
        release_images.check_dongle_app(esp_image(), "0.3.0")
        self.assertEqual(release_images.image_header(esp_image())["flash_size"], "16MB")

    def test_wrong_version_chip_or_flash_settings_are_refused(self):
        for image, why in [
            (esp_image(version=b"zrh-donglem-0.2.0"), "reports"),
            (esp_image(version=b"tbr-hub-0.3.0"), "reports"),
            (esp_image(chip_id=9), "header"),            # an S3 image
            (esp_image(size_freq=0x4F), "header"),       # 80 MHz: SONOFF's bootloader runs 40 MHz
            (esp_image(size_freq=0x30), "header"),       # 8 MB
            (esp_image(mode=0), "header"),               # QIO
            (esp_image(min_rev=0), "header"),            # without CONFIG_ESP32_REV_MIN_3
            (esp_image(hash_appended=0), "header"),      # SONOFF's OTA checks the appended SHA-256
            (esp_image() + b"tbr-hub-build:features=mqtt;psram=quad;", "marker"),
        ]:
            with self.subTest(why=why, image=image[:24].hex()), self.assertRaisesRegex(release_images.ReleaseError, why):
                release_images.check_dongle_app(image, "0.3.0")

    def test_s3_otadata_boots_the_hub_not_the_updater(self):
        data = release_images.otadata_ota0(0x2000)
        self.assertEqual(len(data), 0x2000)
        self.assertEqual(int.from_bytes(data[:4], "little"), 1, "seq 1: ota_0 of one OTA slot")
        self.assertEqual(int.from_bytes(data[24:28], "little"), 2, "valid: no trial after a USB install")
        self.assertEqual(data[0x1000:], b"\xff" * 0x1000)

    def test_otadata_sector_selects_ota_1_over_sonoff_entry(self):
        sector = release_images.dongle_otadata()
        self.assertEqual(len(sector), release_images.OTADATA_SECTOR)
        self.assertEqual(int.from_bytes(sector[:4], "little"), 2)

    def test_board_entry_writes_only_ota_1_and_otadata_sector_1(self):
        parts = release_images.partitions(release_images.ROOT / release_images.DONGLE["csv"])
        app = {"name": "zrh-donglem-0.3.0-app.bin", "size": 2_960_000, "sha256": "0" * 64, "offset": parts["ota_1"][0]}
        otadata = {"name": "zrh-donglem-0.3.0-otadata-ota1.bin", "size": 0x1000, "sha256": "1" * 64,
                   "offset": parts["otadata"][0] + release_images.OTADATA_SECTOR}
        board = release_images.dongle_entry("0.3.0", parts, app, otadata)
        dev = release_images.dongle_entry("0.3.0", parts, {**app, "name": "zrh-donglem-0.3.0-devtools-app.bin"}, otadata, True)
        self.assertEqual((dev["id"], dev["edition"]), ("sonoff-dongle-max-devtools", "devtools"))
        self.assertIn("dev", dev["features"])
        self.assertIn("Developer edition", dev["title"])
        self.assertNotIn("edition", board)
        self.assertIs(board["web_install"], False)
        # Both routes start with the check of otadata and of ota_1's start, against this release's sector file.
        self.assertEqual(board["precheck"][:2], ["esptool --chip esp32 --port <PORT> read-flash 0x5C000 0x2000 otadata.bin",
                                                 "esptool --chip esp32 --port <PORT> read-flash 0x660000 0x100 ota1.bin"])
        self.assertIn("zrh-donglem-0.3.0-otadata-ota1.bin", board["precheck"][2])
        self.assertTrue(board["install_steps"][0].startswith("First, for either route"))
        self.assertIn(board["precheck"][2], board["install_steps"][0])
        self.assertTrue(board["experimental"])
        self.assertEqual(board["flash"], ["app", "otadata_ota1"])
        self.assertEqual((board["files"]["app"]["offset"], board["files"]["otadata_ota1"]["offset"]), (0x660000, 0x5D000))
        self.assertEqual([p["name"] for p in board["preserved"]],
                         ["bootloader", "partition_table", "nvs", "otadata sector 0", "phy_init", "ota_0", "files"])
        for role in board["flash"]:
            f = board["files"][role]
            for kept in board["preserved"]:
                with self.subTest(role=role, kept=kept["name"]):
                    self.assertTrue(f["offset"] + f["size"] <= kept["offset"] or kept["offset"] + kept["size"] <= f["offset"])
        self.assertLessEqual(app["size"], parts["ota_1"][1])

    def test_precheck_goes_on_only_for_stock_slots_or_a_usb_installed_hub(self):
        board = release_images.dongle_entry(
            "0.3.0", release_images.partitions(release_images.ROOT / release_images.DONGLE["csv"]),
            {"name": "zrh-donglem-0.3.0-app.bin", "size": 1, "sha256": "0" * 64, "offset": 0x660000},
            {"name": "zrh-donglem-0.3.0-otadata-ota1.bin", "size": 4096, "sha256": "1" * 64, "offset": 0x5D000})
        code = board["precheck"][2].removeprefix('python3 -c "').removesuffix('"')
        spec = importlib.util.spec_from_file_location("make_otadata", Path(__file__).resolve().parent / "make-otadata.py")
        otadata = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(otadata)
        ours, blank = release_images.dongle_otadata(), b"\xff" * 4096
        hub, sonoff, erased = esp_image(version=b"zrh-donglem-0.3.0"), esp_image(version=b"1.0.8"), b"\xff" * 0x100
        cases = [
            ("stock", otadata.sector(1) + blank, erased, "OK"),
            ("hub installed with the USB parts", otadata.sector(1) + ours, hub, "OK"),
            # SONOFF's updater into ota_1, its application confirmed (VALID): the sector equals ours.
            ("SONOFF self-update, confirmed", otadata.sector(1) + ours, sonoff, "STOP"),
            ("SONOFF self-update, unconfirmed", otadata.sector(1) + otadata.sector(2, otadata.STATES["undefined"]), sonoff, "STOP"),
            ("stock confirm after a hub", otadata.sector(3, otadata.STATES["undefined"]) + ours, hub, "STOP"),
            ("erased chip", blank + blank, erased, "STOP"),
        ]
        with tempfile.TemporaryDirectory() as tmp:
            Path(tmp, "zrh-donglem-0.3.0-otadata-ota1.bin").write_bytes(ours)
            for name, data, ota1, want in cases:
                Path(tmp, "otadata.bin").write_bytes(data)
                Path(tmp, "ota1.bin").write_bytes(ota1[:0x100].ljust(0x100, b"\xff"))
                out = subprocess.run([sys.executable, "-c", code], cwd=tmp, capture_output=True, text=True, check=True)
                with self.subTest(case=name):
                    self.assertTrue(out.stdout.startswith(want), out.stdout)


class LiteImageTests(unittest.TestCase):
    def lite_image(self, **kw):
        return esp_image(**{"size_freq": 0x20, "min_rev": 0, "version": b"zrh-lite-0.5.0", **kw})

    def test_hmg01_plus_settings_pass(self):
        release_images.check_lite_app(self.lite_image(), "zrh-lite", "0.5.0")
        release_images.check_lite_app(self.lite_image(version=b"zrh-lite-znp-0.5.0"), "zrh-lite-znp", "0.5.0")
        # The lite updater: the same flash settings.
        release_images.check_lite_app(self.lite_image(version=b"zrh-safeboot-0.1.0"), "zrh-safeboot", "0.1.0")

    def test_other_versions_chips_or_flash_settings_are_refused(self):
        for image, firmware, why in [
            (self.lite_image(version=b"zrh-lite-znp-0.5.0"), "zrh-lite", "reports"),   # the other image
            (self.lite_image(version=b"zrh-lite-0.4.4"), "zrh-lite", "reports"),
            (self.lite_image(chip_id=9), "zrh-lite", "header"),                       # an S3 image
            (self.lite_image(size_freq=0x40), "zrh-lite", "header"),                  # 16 MB
            (self.lite_image(size_freq=0x2F), "zrh-lite", "header"),                  # 80 MHz
            (self.lite_image(min_rev=300), "zrh-lite", "header"),
            (self.lite_image() + b"tbr-hub-build:features=mqtt;psram=quad;", "zrh-lite", "marker"),
        ]:
            with self.subTest(why=why, image=image[:24].hex()), self.assertRaisesRegex(release_images.ReleaseError, why):
                release_images.check_lite_app(image, firmware, "0.5.0")

    def test_sdkconfig_without_psram_with_tls_off_4_mb_and_rollback(self):
        good = ('CONFIG_MBEDTLS_TLS_DISABLED=y\nCONFIG_ESPTOOLPY_FLASHSIZE="4MB"\nCONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE=y\n'
                "# CONFIG_ESP_ERR_TO_NAME_LOOKUP is not set\n")
        release_images.check_lite_sdkconfig(good)
        for bad in (good + "CONFIG_SPIRAM=y\n", good.replace("4MB", "16MB"), good.replace("TLS_DISABLED=y", "TLS_DISABLED=n"),
                    # The gateway's default: an update's trial never ends in the updater.
                    good.replace("ROLLBACK_ENABLE=y", "ROLLBACK_ENABLE=n"),
                    # ESP-IDF's error name table (about 7 KB).
                    good.replace("# CONFIG_ESP_ERR_TO_NAME_LOOKUP is not set", "CONFIG_ESP_ERR_TO_NAME_LOOKUP=y")):
            with self.subTest(bad=bad), self.assertRaises(release_images.ReleaseError):
                release_images.check_lite_sdkconfig(bad)

    def test_sdkconfig_of_an_iram_heap_has_one_core_and_no_rtc_heap(self):
        good = ('CONFIG_MBEDTLS_TLS_DISABLED=y\nCONFIG_ESPTOOLPY_FLASHSIZE="4MB"\nCONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE=y\n'
                "# CONFIG_ESP_ERR_TO_NAME_LOOKUP is not set\nCONFIG_ESP32_IRAM_AS_8BIT_ACCESSIBLE_MEMORY=y\nCONFIG_FREERTOS_UNICORE=y\n"
                "# CONFIG_ESP_SYSTEM_ALLOW_RTC_FAST_MEM_AS_HEAP is not set\n")
        release_images.check_lite_sdkconfig(good)
        # ESP-IDF's default with one core: 8 KiB of RTC memory counted as DRAM.
        for bad in (good.replace("# CONFIG_ESP_SYSTEM_ALLOW_RTC_FAST_MEM_AS_HEAP is not set", "CONFIG_ESP_SYSTEM_ALLOW_RTC_FAST_MEM_AS_HEAP=y"),
                    good.replace("CONFIG_FREERTOS_UNICORE=y", "# CONFIG_FREERTOS_UNICORE is not set")):
            with self.subTest(bad=bad), self.assertRaisesRegex(release_images.ReleaseError, "IRAM heap"):
                release_images.check_lite_sdkconfig(bad)

    def test_the_bootloader_is_the_images_own_builds(self):
        """A target directory that is kept has the ESP-IDF builds of both settings, with other bootloaders."""
        common = ('CONFIG_MBEDTLS_TLS_DISABLED=y\nCONFIG_ESPTOOLPY_FLASHSIZE="4MB"\nCONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE=y\n'
                  "# CONFIG_ESP_ERR_TO_NAME_LOOKUP is not set\n")
        heap = ("CONFIG_ESP32_IRAM_AS_8BIT_ACCESSIBLE_MEMORY=y\nCONFIG_FREERTOS_UNICORE=y\n"
                "# CONFIG_ESP_SYSTEM_ALLOW_RTC_FAST_MEM_AS_HEAP is not set\n")
        (release_images.ROOT / "target").mkdir(exist_ok=True)
        images = json.loads(release_images.IMAGES_JSON.read_text())["images"]
        for find, firmware in ((release_images.lite_bootloader, release_images.LITE[0]["firmware"]), (release_images.gw03_bootloader, "zrh-gw03")):
            has = any("firmware/gateway/sdkconfig.iram-heap" in i["sdkconfig"] for i in images if i["firmware"] == firmware)
            for order in ("ab", "ba"):
                with self.subTest(firmware=firmware, order=order), tempfile.TemporaryDirectory(dir=release_images.ROOT / "target") as d:
                    for name, with_heap in zip(order, (True, False)):
                        out = Path(d, f"xtensa-esp32-espidf/release/build/esp-idf-sys-{name}/out")
                        (out / "build/bootloader").mkdir(parents=True)
                        (out / "sdkconfig").write_text(f'CONFIG_APP_PROJECT_VER="{firmware}-0.0.0"\n' + common + (heap if with_heap else ""))
                        (out / "build/bootloader/bootloader.bin").write_bytes(b"one core" if with_heap else b"two cores")
                    target = Path(d).relative_to(release_images.ROOT)
                    self.assertEqual(find(str(target)).read_bytes(), b"one core" if has else b"two cores")

    def test_entries_list_the_shared_parts_and_install_with_an_erase(self):
        parts = release_images.partitions(release_images.ROOT / release_images.LITE_CSV)
        app_off, slot = parts[release_images.LITE_APP_PARTITION]
        self.assertEqual((app_off, slot), (0xF0000, 2_949_120))
        self.assertEqual(parts[release_images.SAFEBOOT_PARTITION], (0x10000, 917_504))
        self.assertEqual(parts["otadata"], (0xE000, 0x2000))
        f = lambda name, off, size=4096: {"name": name, "size": size, "sha256": "0" * 64, "offset": off}
        shared = {"bootloader": f("zrh-lite-0.5.0-bootloader.bin", 0x1000, 26_000),
                  "partition_table": f("zrh-lite-0.5.0-partitions.bin", 0x8000, 3072),
                  "otadata": f("zrh-lite-0.5.0-otadata.bin", 0xE000, 0x2000),
                  "safeboot": f("zrh-safeboot-0.1.0-lite.bin", 0x10000, 880_000)}
        entries = [release_images.lite_entry(spec, "0.5.0", f(f"{spec['firmware']}-0.5.0-full.bin", 0, 4 << 20), shared,
                                             f(f"{spec['firmware']}-0.5.0-app.bin", app_off, 2_650_000), "0.1.0")
                   for spec in release_images.LITE]
        self.assertEqual([e["id"] for e in entries], ["hmg01-plus", "hmg01-plus-znp"])
        for e in entries:
            with self.subTest(board=e["id"]):
                # The web flasher installs it, the full image at 0x0 with an erase only, then Improv.
                self.assertIs(e["web_install"], True)
                self.assertEqual(e["improv"], {"firmware": e["firmware"], "wait_time": 20})
                self.assertEqual((e["edition"], e["chip_family"], e["flash_size"]), ("lite", "ESP32", "4MB"))
                self.assertIn("untested", e["hardware_status"])
                self.assertEqual(e["flash"], ["full"])
                self.assertIs(e["usb_erase"], True)
                self.assertEqual(e["files"]["bootloader"]["name"], "zrh-lite-0.5.0-bootloader.bin")
                self.assertEqual(e["files"]["partition_table"]["name"], "zrh-lite-0.5.0-partitions.bin")
                self.assertEqual(e["files"]["safeboot"]["name"], "zrh-safeboot-0.1.0-lite.bin")
                self.assertEqual(e["safeboot_version"], "zrh-safeboot-0.1.0")
                self.assertEqual((e["files"]["full"]["offset"], e["files"]["app"]["partition"]), (0, "app"))
                roles = ("bootloader", "partition_table", "otadata", "safeboot", "app")
                parts = sorted((e["files"][r]["offset"], e["files"][r]["offset"] + e["files"][r]["size"]) for r in roles)
                self.assertTrue(all(a[1] <= b[0] for a, b in zip(parts, parts[1:])), parts)
                steps = " ".join(e["install_steps"])
                self.assertIn(f"write-flash 0x0 {e['firmware']}-0.5.0-full.bin", steps)
                # The parts in flash order, the updater and otadata among them.
                self.assertIn("write-flash 0x1000 zrh-lite-0.5.0-bootloader.bin 0x8000 zrh-lite-0.5.0-partitions.bin "
                              "0xE000 zrh-lite-0.5.0-otadata.bin 0x10000 zrh-safeboot-0.1.0-lite.bin "
                              f"0xF0000 {e['firmware']}-0.5.0-app.bin", steps)
        self.assertEqual(entries[1]["app_version"], "zrh-lite-znp-0.5.0")
        self.assertEqual(entries[1]["features"], ["lite", "znp"])


class ZbbpImageTests(unittest.TestCase):
    GOOD = ("CONFIG_SPIRAM=y\nCONFIG_SPIRAM_IGNORE_NOTFOUND=y\nCONFIG_D0WD_PSRAM_CS_IO=18\nCONFIG_D0WD_PSRAM_CLK_IO=5\n"
            "CONFIG_ESP32_REV_MIN_FULL=300\nCONFIG_MBEDTLS_TLS_DISABLED=y\nCONFIG_ESPTOOLPY_FLASHSIZE=\"4MB\"\n"
            "CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE=y\n# CONFIG_ESP_ERR_TO_NAME_LOOKUP is not set\n")

    def test_sdkconfig_with_psram_on_the_boards_pins_and_revision_3(self):
        release_images.check_zbbp_sdkconfig(self.GOOD)
        for bad in (self.GOOD.replace("CONFIG_SPIRAM=y", "CONFIG_SPIRAM=n"),
                    # ESP-IDF's default PSRAM pins: the board has GPIO18 and GPIO5.
                    self.GOOD.replace("CS_IO=18", "CS_IO=16"), self.GOOD.replace("CLK_IO=5", "CLK_IO=17"),
                    # Older chips: the PSRAM cache workaround would be built in.
                    self.GOOD.replace("REV_MIN_FULL=300", "REV_MIN_FULL=0"),
                    self.GOOD.replace("ROLLBACK_ENABLE=y", "ROLLBACK_ENABLE=n"), self.GOOD.replace("4MB", "16MB"),
                    self.GOOD.replace("# CONFIG_ESP_ERR_TO_NAME_LOOKUP is not set", "CONFIG_ESP_ERR_TO_NAME_LOOKUP=y")):
            with self.subTest(bad=bad), self.assertRaises(release_images.ReleaseError):
                release_images.check_zbbp_sdkconfig(bad)

    def test_the_app_is_for_chip_revision_3(self):
        image = esp_image(size_freq=0x20, min_rev=300, version=b"zrh-zbbp-0.5.0")
        release_images.check_lite_app(image, "zrh-zbbp", "0.5.0", release_images.ZBBP_MIN_REV_FULL)
        for bad, firmware in [(esp_image(size_freq=0x20, min_rev=0, version=b"zrh-zbbp-0.5.0"), "zrh-zbbp"),
                              (esp_image(size_freq=0x20, min_rev=300, version=b"zrh-lite-znp-0.5.0"), "zrh-zbbp")]:
            with self.subTest(firmware=firmware), self.assertRaises(release_images.ReleaseError):
                release_images.check_lite_app(bad, firmware, "0.5.0", release_images.ZBBP_MIN_REV_FULL)

    def test_entry_is_listed_with_manual_steps_on_the_lite_table(self):
        parts = release_images.partitions(release_images.ROOT / release_images.LITE_CSV)
        app_off, _ = parts[release_images.LITE_APP_PARTITION]
        f = lambda name, off, size=4096: {"name": name, "size": size, "sha256": "0" * 64, "offset": off}
        files = {"bootloader": f("zrh-zbbp-0.5.0-bootloader.bin", 0x1000, 27_000),
                 "partition_table": f("zrh-zbbp-0.5.0-partitions.bin", 0x8000, 3072),
                 "otadata": f("zrh-zbbp-0.5.0-otadata.bin", 0xE000, 0x2000),
                 "safeboot": f("zrh-safeboot-0.1.0-zbbp.bin", 0x10000, 800_000)}
        e = release_images.zbbp_entry("0.5.0", f("zrh-zbbp-0.5.0-full.bin", 0, 4 << 20), files,
                                      f("zrh-zbbp-0.5.0-app.bin", app_off, 2_780_000), "0.1.0")
        self.assertEqual((e["id"], e["firmware"], e["app_version"]), ("zbbridge-pro", "zrh-zbbp", "zrh-zbbp-0.5.0"))
        self.assertEqual((e["edition"], e["layout"], e["psram"], e["flash_size"]), ("lite", "safeboot-lite-4mb", "quad", "4MB"))
        self.assertIn("field-reported", e["hardware_status"])
        # Field-tested: no confirmation in the web flasher, still experimental.
        self.assertIs(e["experimental"], True)
        self.assertIs(e["hardware_tested"], True)
        # Listed, never installed by the page: no install button, and no `usb_erase` with the full image
        # alone (the web flasher would make that its erase-only install).
        self.assertIs(e["web_install"], False)
        self.assertNotIn("usb_erase", e)
        self.assertNotIn("improv", e)
        self.assertEqual(e["flash"], ["full"])
        self.assertEqual(e["files"]["safeboot"]["name"], "zrh-safeboot-0.1.0-zbbp.bin")
        steps = " ".join(e["install_steps"])
        for want in ("J3", "GPIO0", "read-flash 0 0x400000 zbbp-esp32-a.bin", "-b.bin", "cmp", "erase-flash",
                     "write-flash 0x0 zrh-zbbp-0.5.0-full.bin", "0x10000 zrh-safeboot-0.1.0-zbbp.bin 0xF0000 zrh-zbbp-0.5.0-app.bin",
                     "Z-Stack 3.x.0", "docs/zbbridge-pro.md"):
            self.assertIn(want, steps)

    def test_its_elf_is_scanned_for_s32c1i(self):
        with mock.patch.object(release_images, "has_feature", return_value=False):
            self.assertEqual(release_images.hub_elfs(False, False, "target-zbbp"),
                             [("esp32", release_images.ROOT / "target-zbbp/xtensa-esp32-espidf/release/zrh-zbbp")])
            self.assertEqual(release_images.hub_elfs(False, False), [])


class Gw90ImageTests(unittest.TestCase):
    GOOD = ('CONFIG_MBEDTLS_TLS_DISABLED=y\nCONFIG_ESPTOOLPY_FLASHSIZE="16MB"\nCONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE=y\n'
            "CONFIG_ESP_WIFI_SOFTAP_SUPPORT=y\n# CONFIG_SPIRAM is not set\nCONFIG_ESP_ERR_TO_NAME_LOOKUP=y\n")

    def test_sdkconfig_without_psram_16_mb_with_rollback_and_the_setup_access_point(self):
        release_images.check_gw90_sdkconfig(self.GOOD)
        for bad in (self.GOOD + "CONFIG_SPIRAM=y\n", self.GOOD.replace("16MB", "4MB"),
                    self.GOOD.replace("TLS_DISABLED=y", "TLS_DISABLED=n"),
                    self.GOOD.replace("ROLLBACK_ENABLE=y", "ROLLBACK_ENABLE=n"),
                    self.GOOD.replace("SOFTAP_SUPPORT=y", "SOFTAP_SUPPORT=n"),
                    # The 16 MB image keeps ESP-IDF's error names (the lite defaults leave them out).
                    self.GOOD.replace("CONFIG_ESP_ERR_TO_NAME_LOOKUP=y", "# CONFIG_ESP_ERR_TO_NAME_LOOKUP is not set")):
            with self.subTest(bad=bad), self.assertRaises(release_images.ReleaseError):
                release_images.check_gw90_sdkconfig(bad)

    def test_the_app_and_its_updater_are_for_16_mb(self):
        flash = release_images.GW90_HEADER
        release_images.check_lite_app(esp_image(size_freq=0x40, min_rev=0, version=b"zrh-gw90-0.5.0"), "zrh-gw90", "0.5.0",
                                      flash=flash)
        release_images.check_lite_app(esp_image(size_freq=0x40, min_rev=0, version=b"zrh-safeboot-0.1.0"), "zrh-safeboot",
                                      "0.1.0", flash=flash)
        for bad in (esp_image(size_freq=0x20, min_rev=0, version=b"zrh-gw90-0.5.0"),         # 4 MB
                    esp_image(size_freq=0x40, min_rev=0, version=b"zrh-lite-znp-0.5.0"),     # the HMG-01 Plus's
                    esp_image(size_freq=0x40, min_rev=300, version=b"zrh-gw90-0.5.0")):
            with self.subTest(header=bad[:24].hex()), self.assertRaises(release_images.ReleaseError):
                release_images.check_lite_app(bad, "zrh-gw90", "0.5.0", flash=flash)

    def test_entry_installs_the_16_mb_image_with_an_erase(self):
        parts = release_images.partitions(release_images.ROOT / release_images.GW90_CSV)
        app_off, slot = parts[release_images.GW90_APP_PARTITION]
        self.assertEqual((app_off, slot), (0x200000, 6 << 20))
        self.assertEqual(parts[release_images.SAFEBOOT_PARTITION], (0x10000, 0x1F0000))
        self.assertEqual((parts["otadata"], parts["hubdata"]), ((0xE000, 0x2000), (0x800000, 8 << 20)))
        f = lambda name, off, size=4096: {"name": name, "size": size, "sha256": "0" * 64, "offset": off}
        files = {"bootloader": f("zrh-gw90-0.5.0-bootloader.bin", 0x1000, 26_000),
                 "partition_table": f("zrh-gw90-0.5.0-partitions.bin", 0x8000, 3072),
                 "otadata": f("zrh-gw90-0.5.0-otadata.bin", 0xE000, 0x2000),
                 "safeboot": f("zrh-safeboot-0.1.0-gw90.bin", 0x10000, 880_000)}
        e = release_images.gw90_entry("0.5.0", f("zrh-gw90-0.5.0-full.bin", 0, 16 << 20), files,
                                      f("zrh-gw90-0.5.0-app.bin", app_off, 2_750_000), "0.1.0")
        self.assertEqual((e["id"], e["firmware"], e["app_version"]), ("avatto-gw90", "zrh-gw90", "zrh-gw90-0.5.0"))
        self.assertEqual((e["layout"], e["psram"], e["flash_size"], e["chip_family"]), ("safeboot-16mb", None, "16MB", "ESP32"))
        self.assertEqual(e["features"], ["lite", "znp", "ota-store", "catalog-full"])
        self.assertIn("field-reported", e["hardware_status"])
        self.assertIs(e["experimental"], True)
        self.assertIs(e["hardware_tested"], True)
        # The web flasher's erase-only install (usb_erase with the full image alone at 0x0), then Improv.
        self.assertIs(e["web_install"], True)
        self.assertIs(e["usb_erase"], True)
        self.assertEqual((e["flash"], e["files"]["full"]["offset"]), (["full"], 0))
        self.assertEqual(e["improv"], {"firmware": "zrh-gw90", "wait_time": 20})
        self.assertEqual(e["files"]["safeboot"]["name"], "zrh-safeboot-0.1.0-gw90.bin")
        roles = ("bootloader", "partition_table", "otadata", "safeboot", "app")
        spans = sorted((e["files"][r]["offset"], e["files"][r]["offset"] + e["files"][r]["size"]) for r in roles)
        self.assertTrue(all(a[1] <= b[0] for a, b in zip(spans, spans[1:])), spans)
        steps = " ".join(e["install_steps"])
        for want in ("read-flash 0 ALL gw90-esp32-a.bin", "-b.bin", "cmp", "erase-flash", "write-flash 0x0 zrh-gw90-0.5.0-full.bin",
                     "0x10000 zrh-safeboot-0.1.0-gw90.bin 0x200000 zrh-gw90-0.5.0-app.bin", "docs/avatto-gw90.md",
                     "zrh-avatto-gw90-XXXX"):
            self.assertIn(want, steps)


class ImagesJsonTests(unittest.TestCase):
    """boards/generated/images.json (RFC 0001's image layer, tools/boardc) against this tool's own tables and the
    entries it writes from them: the same values until release-images.py reads it (RFC 0001, PR 6)."""

    @staticmethod
    def images():
        data = json.loads((release_images.ROOT / "boards/generated/images.json").read_text())
        return {i["id"]: i for i in data["images"]}

    @staticmethod
    def f(name, off):
        return {"name": name, "size": 4096, "sha256": "0" * 64, "offset": off}

    def safeboot_parts(self, i):
        f = self.f
        return {r: f(f"{r}.bin", off) for r, off in (("bootloader", 0x1000), ("partition_table", 0x8000),
                                                       ("otadata", 0xE000), ("safeboot", i["updater"]["offset"]))}

    def tables(self):
        """Per image id: (this tool's table entry, its build constants, the manifest entry it writes)."""
        m, f = release_images, self.f
        out = {}
        i = self.images()
        gw = i["avatto-gw90"]
        out["avatto-gw90"] = (m.GW90, {"target_dir": m.GW90_TARGET, "updater_target": m.GW90_SAFEBOOT_TARGET,
                                       "csv": m.GW90_CSV, "app_partition": m.GW90_APP_PARTITION, "header": m.GW90_HEADER,
                                       "hardware_status": m.GW90_HARDWARE_STATUS, "min_rev_full": 0, "build": m.build_gw90},
                              m.gw90_entry("0.5.0", f("full.bin", 0), self.safeboot_parts(gw),
                                           f("app.bin", gw["app_offset"]), "0.1.0"))
        for spec in m.LITE:
            li = i[spec["id"]]
            out[spec["id"]] = (spec, {"target_dir": m.LITE_TARGET, "updater_target": m.SAFEBOOT_TARGET, "csv": m.LITE_CSV,
                                      "app_partition": m.LITE_APP_PARTITION, "header": m.LITE_HEADER,
                                      "hardware_status": m.LITE_HARDWARE_STATUS, "min_rev_full": 0,
                                      "build": m.build_lite_safeboot},
                               m.lite_entry(spec, "0.5.0", f("full.bin", 0), self.safeboot_parts(li),
                                            f("app.bin", li["app_offset"]), "0.1.0"))
        g3 = i["eachen-zb-gw03"]
        out["eachen-zb-gw03"] = (m.GW03, {"target_dir": m.GW03_TARGET, "updater_target": m.GW03_SAFEBOOT_TARGET,
                                          "csv": m.LITE_CSV, "app_partition": m.LITE_APP_PARTITION, "header": m.LITE_HEADER,
                                          "hardware_status": m.GW03_HARDWARE_STATUS, "min_rev_full": 0,
                                          "build": m.build_gw03},
                                 m.gw03_entry("0.5.0", f("full.bin", 0), self.safeboot_parts(g3),
                                              f("app.bin", g3["app_offset"]), "0.1.0"))
        s3 = i["s3-mg21"]
        out["s3-mg21"] = (m.S3MG21, {"target_dir": m.S3MG21_TARGET, "updater_target": m.S3MG21_SAFEBOOT_TARGET,
                                     "csv": m.S3MG21_CSV, "app_partition": m.S3MG21_APP_PARTITION,
                                     "header": m.S3MG21_HEADER, "hardware_status": m.S3MG21_HARDWARE_STATUS,
                                     "min_rev_full": 0, "build": m.build_s3mg21,
                                     "target_default": m.s3mg21_tables(m.S3MG21)[0]},
                          m.s3mg21_entry("0.5.0", f("full.bin", 0), self.safeboot_parts(s3),
                                         f("app.bin", s3["app_offset"]), "0.1.0"))
        su = i["s3-mg21-usj"]
        out["s3-mg21-usj"] = (m.S3MG21_USJ, {"target_dir": m.S3MG21_USJ_TARGET,
                                             "updater_target": m.S3MG21_USJ_SAFEBOOT_TARGET,
                                             "csv": m.S3MG21_CSV, "app_partition": m.S3MG21_APP_PARTITION,
                                             "header": m.S3MG21_HEADER, "hardware_status": m.S3MG21_USJ_HARDWARE_STATUS,
                                             "min_rev_full": 0, "build": m.build_s3mg21,
                                             "target_default": m.s3mg21_tables(m.S3MG21_USJ)[0]},
                              m.s3mg21_entry("0.5.0", f("full.bin", 0), self.safeboot_parts(su),
                                             f("app.bin", su["app_offset"]), "0.1.0", m.S3MG21_USJ))
        mp = i["sonoff-dongle-mp10"]
        out["sonoff-dongle-mp10"] = (m.MP10, {"target_dir": m.MP10_TARGET, "updater_target": m.MP10_SAFEBOOT_TARGET,
                                              "csv": m.MP10_CSV, "app_partition": m.MP10_APP_PARTITION,
                                              "header": m.MP10_HEADER, "hardware_status": m.MP10_HARDWARE_STATUS,
                                              "min_rev_full": 0, "build": m.build_mp10},
                                     m.mp10_entry("0.5.0", f("full.bin", 0), self.safeboot_parts(mp),
                                                  f("app.bin", mp["app_offset"]), "0.1.0"))
        zb = i["zbbridge-pro"]
        out["zbbridge-pro"] = (m.ZBBP, {"target_dir": m.ZBBP_TARGET, "updater_target": m.ZBBP_SAFEBOOT_TARGET,
                                        "csv": m.LITE_CSV, "app_partition": m.LITE_APP_PARTITION, "header": m.LITE_HEADER,
                                        "hardware_status": m.ZBBP_HARDWARE_STATUS, "min_rev_full": m.ZBBP_MIN_REV_FULL,
                                        "build": m.build_zbbp},
                               m.zbbp_entry("0.5.0", f("full.bin", 0), self.safeboot_parts(zb),
                                            f("app.bin", zb["app_offset"]), "0.1.0"))
        for matter, spec, target, hw, build in (
                (False, m.PR2, m.PR2_TARGET, m.PR2_HARDWARE_STATUS, m.build_pr2),
                (True, m.PR2_MATTER, m.PR2_MATTER_TARGET, m.PR2_MATTER_HARDWARE_STATUS, m.build_pr2_matter)):
            pi = i[spec["id"]]
            out[spec["id"]] = (spec, {"target_dir": target, "updater_target": m.PR2_SAFEBOOT_TARGET, "csv": m.PR2_CSV,
                                      "app_partition": m.PR2_APP_PARTITION, "header": m.PR2_HEADER,
                                      "hardware_status": hw, "min_rev_full": 0, "build": build,
                                      # Both run tbr-hub; zrh-pr2's build makes the updater both use.
                                      "package": "tbr-hub", "updater_build": m.build_pr2},
                               m.pr2_entry("0.5.0", f("full.bin", 0), self.safeboot_parts(pi),
                                           f("app.bin", pi["app_offset"]), "0.1.0", matter))
        d = m.DONGLE
        parts = m.partitions(m.ROOT / d["csv"])
        for devtools, target in ((False, "target"), (True, "target-devtools")):
            e = m.dongle_entry("0.5.0", parts, f("app.bin", parts[d["app_partition"]][0]),
                               f("otadata.bin", parts["otadata"][0] + m.OTADATA_SECTOR), devtools)
            out[e["id"]] = (d, {"target_dir": target, "csv": d["csv"], "app_partition": d["app_partition"],
                                "header": {"chip": "esp32", "flash_size": d["flash_size"], "flash_freq": d["flash_freq"]},
                                "hardware_status": d["hardware_status"], "min_rev_full": d["min_rev_full"],
                                "build": m.build_dongle}, e)
        return out

    def test_every_image_is_this_tools_table_and_entry(self):
        m, images, tables = release_images, self.images(), self.tables()
        # Every image of the release is in the registry: these, and the Thread BR board's (below).
        self.assertEqual(set(images), set(tables) | {b["id"] for b in release_images.BOARDS})
        for id_, (spec, k, e) in tables.items():
            i = images[id_]
            with self.subTest(image=id_):
                for key in ("firmware", "features", "radio", "note", "connect"):
                    if key in spec and not (key == "features" and i["edition"] == "devtools"):
                        self.assertEqual(i[key], spec[key], key)
                for key in ("target_dir", "csv", "app_partition", "hardware_status", "min_rev_full"):
                    self.assertEqual(i[key], k[key], key)
                header = {"chip": i["chip"], "flash_mode": i["flash"]["mode"], "flash_size": i["flash"]["size"],
                          "flash_freq": i["flash"]["freq"]}
                self.assertEqual({x: header[x] for x in k["header"]}, k["header"])
                parts = release_images.partitions(release_images.ROOT / i["csv"])
                self.assertEqual(parts[i["app_partition"]], (i["app_offset"], i["max_app"]))
                # The ELF the tool reads is the package's binary, in the image's target dir (crate builds).
                src = inspect.getsource(k["build"])
                if "target" in inspect.signature(k["build"]).parameters:
                    # Its default, resolved at call time (--tables): the table constant naming the image's dir.
                    const = re.search(r"target = target if target is not None else (\w+)", src).group(1)
                    # build_s3mg21 makes both S3-MG21 images: its default is the image's (s3mg21_tables).
                    self.assertEqual(k.get("target_default", getattr(m, const, None)), i["target_dir"])
                elif id_.startswith("sonoff-dongle-max"):
                    table = m.DONGLE_DEVTOOLS if i["edition"] == "devtools" else m.DONGLE
                    self.assertEqual(table["target_dir"], i["target_dir"])
                self.assertEqual(i["package"], k.get("package", i["firmware"]))
                # The manifest entry's fields that come from the image.
                for key in ("id", "title", "firmware", "chip", "chip_family", "layout", "psram", "features",
                            "experimental", "hardware_status", "web_install"):
                    self.assertEqual(e[key], i[key], key)
                for key in ("radio", "note", "connect"):
                    if key in e and i[key] is not None:
                        self.assertEqual(e[key], i[key], key)
                    if i[key] is not None:
                        self.assertIn(key, e)
                self.assertEqual(e.get("edition", "full"), i["edition"])
                # RFC 0001 decision Q2: every entry says whether a unit ran the hub (the board's status).
                self.assertIs(e["hardware_tested"], i["hardware_tested"])
                # Improv Serial after the install (lite_entry, gw90_entry).
                improv = (i["flasher"] or {}).get("improv_wait_s")
                self.assertEqual(e.get("improv"), improv and {"firmware": i["firmware"], "wait_time": improv})
                # The Dongle Max's developer edition: built only while firmware/donglem has `dev` (main(), hub_elfs).
                if id_.startswith("sonoff-dongle-max"):
                    self.assertEqual(i["requires_feature"], "dev" if i["edition"] == "devtools" else None)
                    self.assertIn("dongle_devtools()", inspect.getsource(m.main))
                    self.assertEqual((m.DONGLE_DEVTOOLS["crate"], m.DONGLE_DEVTOOLS["requires_feature"]),
                                     ("firmware/donglem", "dev"))
                else:
                    self.assertIsNone(i["requires_feature"])
                self.assertEqual(e.get("usb_erase", False), i["usb_erase"])
                self.assertEqual(e["flash_size"], i["flash"]["size"])
                self.assertEqual(e["app_version"], f"{i['firmware']}-0.5.0")
                u = i["updater"]
                if u is None:
                    self.assertNotIn("safeboot", e["files"])
                    continue
                self.assertEqual(u["target_dir"], k["updater_target"])
                self.assertEqual(u["partition"], release_images.SAFEBOOT_PARTITION)
                self.assertEqual(parts[u["partition"]], (u["offset"], u["max_app"]))
                # Boot files and updater of another image (lite: zrh-lite's, named after it, for both images;
                # zrh-pr2-matter: PR2_SHARED of zrh-pr2's entry).
                if id_ == "hmg01-plus-znp":
                    self.assertEqual(i["shares"], m.LITE[0]["id"])
                    self.assertIn("stem = f\"{LITE[0]['firmware']}-{version}\"", inspect.getsource(m.build_lite))
                    self.assertEqual(m.LITE[0]["firmware"], "zrh-lite")
                elif id_ == "sonoff-zbbridge-pr2-matter":
                    self.assertEqual(i["shares"], m.PR2["id"])
                    self.assertEqual(m.PR2_SHARED, ("bootloader", "partition_table", "otadata", "safeboot"))
                else:
                    self.assertIsNone(i["shares"])
                self.assertIsNone(i["bootloader_from"])
                # The updater's asset: zrh-safeboot-<version>-<suffix>.bin, the suffix the image's.
                src = inspect.getsource(k.get("updater_build", k["build"]))
                self.assertRegex(src, r'out / f"zrh-safeboot-\{(sb_)?version\}-\{[A-Za-z_]*(\[0\])?\[\'updater_suffix\'\]\}\.bin"')
                # tools/build-hub-firmware.sh builds the updater with exactly its features.
                script = (release_images.ROOT / "tools/build-hub-firmware.sh").read_text()
                block = script.split(f'if [ "$layout" = {u["build"]} ]; then\n', 1)[1].split("\nfi\n", 1)[0]
                self.assertEqual(re.findall(r"--features (\S+)", block), [",".join(u["features"])] if u["features"] else [])


    def test_every_thread_br_image_is_this_tools_s3_table(self):
        """The Thread BR board's images (BOARDS: layout × PSRAM variant), as build_board writes their entries."""
        m, images = release_images, self.images()
        src = inspect.getsource(m.build_board)
        for b in m.BOARDS:
            i = images[b["id"]]
            with self.subTest(image=b["id"]):
                for key in ("title", "layout", "csv", "app_partition", "features", "psram", "note"):
                    self.assertEqual(i[key], b[key], key)
                self.assertEqual(i["target_dir"], b["target"])
                self.assertEqual(i["flash"]["size"], b["flash_size"])
                self.assertEqual(i["max_app"], b["max_app"])
                self.assertEqual(i["edition"], b.get("edition", "full"))
                self.assertEqual(i["requires_feature"], b.get("requires_feature"))
                self.assertEqual(i["flasher"], {"embedded_psram_mb": b["match"]["embedded_psram_mb"],
                                                "size_group": b.get("size_group"),
                                                "size_group_title": b.get("size_group_title"),
                                                "improv_wait_s": None})
                # build_board's constants.
                self.assertEqual((i["firmware"], i["package"], i["chip"], i["chip_family"]),
                                 ("tbr-hub", "tbr-hub", "esp32s3", "ESP32-S3"))
                for want in ('"firmware": spec["firmware"]', '"chip": spec["chip"]', '"chip_family": spec["chip_family"]',
                             '"connect": spec["connect"]', '"connect_steps": CONNECT_STEPS'):
                    self.assertIn(want, src)
                self.assertEqual((i["connect"], i["connect_steps"]), (m.CONNECT, m.CONNECT_STEPS))
                self.assertIn('"hardware_tested": spec["hardware_tested"]', src)
                self.assertIs(b["hardware_tested"], i["hardware_tested"])
                # One bootloader for every image: idf_bootloader()'s, from TARGET (target/), the 4 MB quad build's.
                self.assertEqual(m.TARGET, m.ROOT / "target/xtensa-esp32s3-espidf/release")
                own = next(x for x in m.BOARDS if x["target"] == "target")
                self.assertEqual(i["bootloader_from"], None if b is own else own["id"])
                self.assertIsNone(i["shares"])
                self.assertNotIn("improv_field", src)
                self.assertEqual((i["experimental"], i["hardware_status"], i["web_install"], i["usb_erase"]),
                                 (False, None, True, False))
                # The updater: target-safeboot's S3 build, an image per flash size (build_safeboot).
                u = i["updater"]
                self.assertEqual((u["build"], u["target_dir"], u["features"]), ("safeboot", m.SAFEBOOT_TARGET, []))
                self.assertEqual(u["suffix"], b["flash_size"].lower())
                self.assertIn('out / f"zrh-safeboot-{version}-{suffix}.bin"', inspect.getsource(m.build_safeboot))
                self.assertIn('build_safeboot(out, size, sb_slot, spec["updater_suffix"])', src)
                parts = m.partitions(m.ROOT / i["csv"])
                self.assertEqual(parts[i["app_partition"]][0], i["app_offset"])
                self.assertEqual(parts[u["partition"]], (u["offset"], u["max_app"]))


class TablesTests(unittest.TestCase):
    """The release tables are boards/generated/images.json's (RFC 0001 PR 7)."""

    def setUp(self):
        self.saved = {name: getattr(release_images, name) for name in release_images.TABLES}
        self.addCleanup(lambda: [setattr(release_images, k, v) for k, v in self.saved.items()])

    def use(self, images):
        for name, value in release_images.tables_from_images(images).items():
            setattr(release_images, name, value)

    def test_the_tables_are_the_registrys(self):
        tables = release_images.tables_from_images(release_images.load_images())
        self.assertEqual(set(tables), set(release_images.TABLES))
        for name in release_images.TABLES:
            with self.subTest(table=name):
                self.assertEqual(getattr(release_images, name), tables[name])
        # The manifest's order of the S3 images: full before devtools, 8 MB before 4 MB, quad before octal.
        self.assertEqual([b["id"] for b in release_images.BOARDS],
                         ["thread-br-s3-hub-8mb", "thread-br-s3-hub-8mb-opi", "thread-br-s3-hub-4mb",
                          "thread-br-s3-hub-4mb-opi", "thread-br-s3-hub-8mb-devtools",
                          "thread-br-s3-hub-8mb-devtools-opi"])
        self.assertEqual([x["id"] for x in release_images.LITE], ["hmg01-plus", "hmg01-plus-znp"])

    def test_a_missing_image_or_another_schema_is_refused(self):
        images = release_images.load_images()
        with self.assertRaisesRegex(release_images.ReleaseError, "no image of board zbbridge-pro"):
            release_images.tables_from_images([i for i in images if i["board"] != "zbbridge-pro"])
        twice = images + [dict(i, id=i["id"] + "-x") for i in images if i["board"] == "avatto-gw90"]
        with self.assertRaisesRegex(release_images.ReleaseError, "2 images of board avatto-gw90"):
            release_images.tables_from_images(twice)
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp, "images.json")
            path.write_text(json.dumps({"schema": 2, "images": images}))
            with self.assertRaisesRegex(release_images.ReleaseError, "schema 2"):
                release_images.load_images(path)

    def test_an_images_values_reach_the_functions_that_use_them(self):
        """Defaults naming a table (a target dir, the lite header) are resolved at call time."""
        self.use([dict(i, flash={**i["flash"], "freq": "80m"}, target_dir="target-lite-x")
                  if i["board"] == "hmg01-plus" else i for i in release_images.load_images()])
        self.assertEqual(release_images.LITE_HEADER["flash_freq"], "80m")
        release_images.check_lite_app(esp_image(size_freq=0x2F, min_rev=0, version=b"zrh-lite-0.5.0"),
                                      "zrh-lite", "0.5.0")    # 4 MB, 80 MHz
        with self.assertRaises(release_images.ReleaseError):
            release_images.check_lite_app(esp_image(size_freq=0x20, min_rev=0, version=b"zrh-lite-0.5.0"),
                                          "zrh-lite", "0.5.0")
        with self.assertRaisesRegex(release_images.ReleaseError, "target-lite-x/"):
            release_images.lite_bootloader()
        # No default of a function is a table object.
        for name, fn in inspect.getmembers(release_images, inspect.isfunction):
            for p in inspect.signature(fn).parameters.values():
                if isinstance(p.default, (str, dict, list)) and p.default:
                    self.assertFalse(any(p.default is self.saved[t] for t in release_images.TABLES), f"{name}({p.name})")

    def test_no_release_value_of_an_image_is_written_into_this_tool(self):
        """The registry is the one place: none of an image's target dirs, layouts, titles, connect texts or
        hardware status is spelled in tools/release-images.py (RFC 0001 PR 7)."""
        src = (release_images.ROOT / "tools/release-images.py").read_text()
        # OTA_STORE_LAYOUTS: a policy check of the images' features (the OTA image store only where the
        # layout has room for it), not a value an image says.
        policy = release_images.OTA_STORE_LAYOUTS
        for i in release_images.load_images():
            values = [i["target_dir"], i["layout"], i["title"], i["connect"], i["hardware_status"], i["radio"],
                      i["note"], i["firmware"], i["package"], i["rust_target"]]
            if i["updater"]:
                values += [i["updater"]["target_dir"], f'-{i["updater"]["suffix"]}.bin']
            for v in values:
                if v and v != "target" and v not in policy:
                    with self.subTest(image=i["id"], value=v[:40]):
                        self.assertNotIn(f'"{v}"' if not v.startswith("-") else v, src)
        # An S3 entry has no field for a value its image may say: the image must keep the implied ones.
        spec = dict(release_images.BOARDS[0], usb_erase=True)
        with self.assertRaisesRegex(release_images.ReleaseError, "no field for usb_erase=True"):
            release_images.build_board(spec, "0.5.0", Path("/nonexistent"), Path("/nonexistent"))

    def test_the_released_images_are_pinned(self):
        """An independent record of what the registry releases: an image added, removed or renamed in
        boards/images must be acknowledged here too (with tools/golden, the manifests)."""
        self.assertEqual([i["id"] for i in release_images.load_images()], [
            "avatto-gw90", "eachen-zb-gw03", "hmg01-plus", "hmg01-plus-znp", "s3-mg21", "s3-mg21-usj", "sonoff-dongle-max",
            "sonoff-dongle-max-devtools", "sonoff-dongle-mp10",
            "sonoff-zbbridge-pr2", "sonoff-zbbridge-pr2-matter", "thread-br-s3-hub-4mb", "thread-br-s3-hub-4mb-opi",
            "thread-br-s3-hub-8mb", "thread-br-s3-hub-8mb-devtools", "thread-br-s3-hub-8mb-devtools-opi",
            "thread-br-s3-hub-8mb-opi", "zbbridge-pro"])
        self.assertEqual((release_images.DONGLE["id"], release_images.DONGLE_DEVTOOLS["id"]),
                         ("sonoff-dongle-max", "sonoff-dongle-max-devtools"))
        self.assertEqual((release_images.PR2["id"], release_images.PR2_MATTER["id"]),
                         ("sonoff-zbbridge-pr2", "sonoff-zbbridge-pr2-matter"))

    def test_a_broken_registry_is_one_line_naming_it(self):
        """Run as a tool, a missing, malformed or incomplete images.json exits with `release-images: …`, no
        traceback; imported, it is a ReleaseError."""
        images = release_images.load_images()
        no_bootloader = [dict(i, bootloader_from=None) for i in images]
        cases = {"missing": None, "malformed": "{", "schema": json.dumps({"schema": 2, "images": images}),
                 "no zbbp": json.dumps({"schema": 1, "images": [i for i in images if i["board"] != "zbbridge-pro"]}),
                 "no bootloader_from": json.dumps({"schema": 1, "images": no_bootloader}),
                 "no field": json.dumps({"schema": 1, "images": [{k: v for k, v in i.items() if k != "flash"}
                                                                  for i in images]})}
        for case, text in cases.items():
            with self.subTest(case=case), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                (root / "tools").mkdir()
                shutil.copyfile(release_images.ROOT / "tools/release-images.py", root / "tools/release-images.py")
                if text is not None:
                    (root / "boards/generated").mkdir(parents=True)
                    (root / "boards/generated/images.json").write_text(text)
                out = subprocess.run([sys.executable, str(root / "tools/release-images.py"), "--list-elfs"],
                                     capture_output=True, text=True)
                self.assertNotEqual(out.returncode, 0)
                self.assertTrue(out.stderr.startswith("release-images: boards/generated/images.json: "), out.stderr)
                self.assertNotIn("Traceback", out.stderr)
                self.assertEqual(len(out.stderr.strip().splitlines()), 1, out.stderr)

    def test_the_command_line_lists_every_hub_elf(self):
        script = release_images.ROOT / "tools/release-images.py"
        out = subprocess.run([sys.executable, str(script), "--list-elfs", "--boards", "all", "--zbbp", "--pr2",
                              "--pr2-matter"], capture_output=True, text=True)
        self.assertEqual(out.returncode, 0, out.stderr)
        self.assertIn("target-pr2/xtensa-esp32s3-espidf/release/tbr-hub", out.stdout)


class Gw03ImageTests(unittest.TestCase):
    def test_entry_is_listed_with_manual_steps_and_marked_field_tested(self):
        parts = release_images.partitions(release_images.ROOT / release_images.LITE_CSV)
        app_off, _ = parts[release_images.LITE_APP_PARTITION]
        f = lambda name, off, size=4096: {"name": name, "size": size, "sha256": "0" * 64, "offset": off}
        files = {"bootloader": f("zrh-gw03-0.6.0-bootloader.bin", 0x1000, 26_000),
                 "partition_table": f("zrh-gw03-0.6.0-partitions.bin", 0x8000, 3072),
                 "otadata": f("zrh-gw03-0.6.0-otadata.bin", 0xE000, 0x2000),
                 "safeboot": f("zrh-safeboot-0.1.2-gw03.bin", 0x10000, 870_000)}
        e = release_images.gw03_entry("0.6.0", f("zrh-gw03-0.6.0-full.bin", 0, 4 << 20), files,
                                      f("zrh-gw03-0.6.0-app.bin", app_off, 2_780_000), "0.1.2")
        self.assertEqual((e["id"], e["firmware"], e["app_version"]), ("eachen-zb-gw03", "zrh-gw03", "zrh-gw03-0.6.0"))
        self.assertEqual((e["edition"], e["layout"], e["psram"], e["flash_size"]), ("lite", "safeboot-lite-4mb", None, "4MB"))
        self.assertEqual(e["features"], ["lite", "ezsp"])
        self.assertIn("field-reported", e["hardware_status"])
        self.assertIs(e["experimental"], True)
        self.assertIs(e["hardware_tested"], True)
        # No USB bridge: listed with its steps, never installed by the page.
        self.assertIs(e["web_install"], False)
        self.assertNotIn("usb_erase", e)
        self.assertNotIn("improv", e)
        self.assertEqual(e["flash"], ["full"])
        steps = " ".join(e["install_steps"])
        for want in ("GPIO0", "read-flash 0 0x400000 gw03-esp32-a.bin", "-b.bin", "cmp", "erase-flash",
                     "write-flash 0x0 zrh-gw03-0.6.0-full.bin",
                     "0x10000 zrh-safeboot-0.1.2-gw03.bin 0xF0000 zrh-gw03-0.6.0-app.bin",
                     "ncp-uart-sw-7.4.5.0_115200.ota", "ncp-uart-sw_6.7.8", "EZSP 8", "V1.2", "V1.4",
                     "pinhole button", "docs/zb-gw03.md"):
            self.assertIn(want, steps)
        self.assertIn("EZSP 8 or newer", e["radio"])

    def test_its_bootloader_comes_from_its_own_lite_build(self):
        with self.assertRaises(release_images.ReleaseError):
            release_images.gw03_bootloader("target-does-not-exist")


class S3Mg21ImageTests(unittest.TestCase):
    GOOD = ('CONFIG_SPIRAM=y\nCONFIG_SPIRAM_MODE_QUAD=y\nCONFIG_SPIRAM_IGNORE_NOTFOUND=y\nCONFIG_MBEDTLS_TLS_DISABLED=y\n'
            'CONFIG_ESPTOOLPY_FLASHSIZE="4MB"\nCONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE=y\nCONFIG_ESP_CONSOLE_UART_DEFAULT=y\n'
            '# CONFIG_ESP_ERR_TO_NAME_LOOKUP is not set\n')

    def test_entry_is_installed_with_an_erase_and_gated_as_untested(self):
        parts = release_images.partitions(release_images.ROOT / release_images.S3MG21_CSV)
        app_off, _ = parts[release_images.S3MG21_APP_PARTITION]
        f = lambda name, off, size=4096: {"name": name, "size": size, "sha256": "0" * 64, "offset": off}
        files = {"bootloader": f("zrh-s3-mg21-0.7.2-bootloader.bin", 0x0, 20_000),
                 "partition_table": f("zrh-s3-mg21-0.7.2-partitions.bin", 0x8000, 3072),
                 "otadata": f("zrh-s3-mg21-0.7.2-otadata.bin", 0xE000, 0x2000),
                 "safeboot": f("zrh-safeboot-0.2.1-s3mg21.bin", 0x10000, 830_000)}
        e = release_images.s3mg21_entry("0.7.2", f("zrh-s3-mg21-0.7.2-full.bin", 0, 4 << 20), files,
                                        f("zrh-s3-mg21-0.7.2-app.bin", app_off, 2_910_000), "0.2.1")
        self.assertEqual((e["id"], e["firmware"], e["app_version"]), ("s3-mg21", "zrh-s3-mg21", "zrh-s3-mg21-0.7.2"))
        self.assertNotIn("edition", e)  # the full edition
        self.assertEqual((e["chip"], e["layout"], e["psram"], e["flash_size"]), ("esp32s3", "safeboot-4mb", "quad", "4MB"))
        self.assertEqual(e["features"], ["ezsp", "mqtt", "mqtt-lite", "ota"])
        self.assertIs(e["experimental"], True)
        self.assertIs(e["hardware_tested"], False)
        self.assertIn("untested", e["hardware_status"])
        # The web flasher's erase-only install over the CH340C (the full image alone at 0x0), then Improv.
        self.assertIs(e["web_install"], True)
        self.assertIs(e["usb_erase"], True)
        self.assertEqual((e["flash"], e["files"]["full"]["offset"]), (["full"], 0))
        self.assertEqual(e["improv"], {"firmware": "zrh-s3-mg21", "wait_time": 20})
        self.assertEqual(app_off, 0xE0000)
        steps = " ".join(e["install_steps"])
        for want in ("BOOT button", "RESET", "read-flash 0 ALL s3mg21-a.bin", "erase-flash",
                     "write-flash 0x0 zrh-s3-mg21-0.7.2-full.bin",
                     "0x0 zrh-s3-mg21-0.7.2-bootloader.bin", "0x10000 zrh-safeboot-0.2.1-s3mg21.bin",
                     "0xE0000 zrh-s3-mg21-0.7.2-app.bin", "EZSP 8 to 19", "Gecko bootloader", "zrh-s3-mg21-XXXX",
                     "docs/egony-s3-mg21.md"):
            self.assertIn(want, steps)
        self.assertIn("hardware flow control", e["radio"])

    def test_its_sdkconfig_is_checked(self):
        release_images.check_s3mg21_sdkconfig(self.GOOD)
        for line in self.GOOD.splitlines():
            with self.subTest(missing=line), self.assertRaises(release_images.ReleaseError):
                release_images.check_s3mg21_sdkconfig(self.GOOD.replace(line + "\n", ""))

    def test_its_bootloader_comes_from_its_own_build(self):
        with self.assertRaises(release_images.ReleaseError):
            release_images.s3mg21_bootloader("target-does-not-exist")

    def test_its_elf_is_checked_for_s32c1i(self):
        # Its Rust heap is in PSRAM: hub-release.yml's S32C1I check lists its ELF.
        elfs = release_images.hub_elfs(False, False, s3mg21_target="target-s3mg21")
        self.assertEqual([(c, e.relative_to(release_images.ROOT).as_posix()) for c, e in elfs],
                         [("esp32s3", "target-s3mg21/xtensa-esp32s3-espidf/release/zrh-s3-mg21")])

    USJ = GOOD.replace("CONFIG_ESP_CONSOLE_UART_DEFAULT=y\n", "CONFIG_ESP_CONSOLE_USB_SERIAL_JTAG=y\n")

    def test_the_rev11s_image_is_its_own_with_the_usb_console(self):
        m = release_images
        parts = m.partitions(m.ROOT / m.S3MG21_CSV)
        app_off, _ = parts[m.S3MG21_APP_PARTITION]
        f = lambda name, off, size=4096: {"name": name, "size": size, "sha256": "0" * 64, "offset": off}
        files = {"bootloader": f("zrh-s3-mg21-usj-0.7.2-bootloader.bin", 0x0, 20_000),
                 "partition_table": f("zrh-s3-mg21-usj-0.7.2-partitions.bin", 0x8000, 3072),
                 "otadata": f("zrh-s3-mg21-usj-0.7.2-otadata.bin", 0xE000, 0x2000),
                 "safeboot": f("zrh-safeboot-0.2.1-s3mg21-usj.bin", 0x10000, 830_000)}
        e = m.s3mg21_entry("0.7.2", f("zrh-s3-mg21-usj-0.7.2-full.bin", 0, 4 << 20), files,
                           f("zrh-s3-mg21-usj-0.7.2-app.bin", app_off, 2_910_000), "0.2.1", m.S3MG21_USJ)
        self.assertEqual((e["id"], e["firmware"], e["app_version"]),
                         ("s3-mg21-usj", "zrh-s3-mg21-usj", "zrh-s3-mg21-usj-0.7.2"))
        self.assertEqual((e["chip"], e["layout"], e["psram"], e["flash_size"]), ("esp32s3", "safeboot-4mb", "quad", "4MB"))
        self.assertEqual(e["features"], m.S3MG21["features"])
        # Field-reported (a tester's rev1.1S ran the equivalent build), still experimental.
        self.assertIs(e["experimental"], True)
        self.assertIs(e["hardware_tested"], True)
        self.assertIn("field-reported", e["hardware_status"])
        # Over the Super Mini's USB-Serial-JTAG with an erase; no Improv (the port re-enumerates at a reset).
        self.assertIs(e["web_install"], True)
        self.assertIs(e["usb_erase"], True)
        self.assertNotIn("improv", e)
        steps = " ".join(e["install_steps"])
        for want in ("Super Mini's own USB-C", "no CH340C", "read-flash 0 ALL s3mg21-a.bin", "erase-flash",
                     "write-flash 0x0 zrh-s3-mg21-usj-0.7.2-full.bin", "0x10000 zrh-safeboot-0.2.1-s3mg21-usj.bin",
                     "0xE0000 zrh-s3-mg21-usj-0.7.2-app.bin", "zrh-s3-mg21-usj-XXXX", "docs/egony-s3-mg21.md"):
            self.assertIn(want, steps)
        self.assertNotIn("CH340C's port", steps)
        # zrh-s3-mg21's entry keeps its own steps (the CH340C).
        plain = m.s3mg21_entry("0.7.2", f("zrh-s3-mg21-0.7.2-full.bin", 0, 4 << 20), files,
                               f("zrh-s3-mg21-0.7.2-app.bin", app_off, 2_910_000), "0.2.1")
        self.assertIn("CH340C reaches the Super Mini's UART0", " ".join(plain["install_steps"]))

    def test_the_rev11s_sdkconfig_has_the_usb_console(self):
        m = release_images
        m.check_s3mg21_sdkconfig(self.USJ, m.S3MG21_USJ)
        # zrh-s3-mg21's console (UART0) is refused for the rev1.1S, and the other way round.
        with self.assertRaisesRegex(m.ReleaseError, "zrh-s3-mg21-usj"):
            m.check_s3mg21_sdkconfig(self.GOOD, m.S3MG21_USJ)
        with self.assertRaises(m.ReleaseError):
            m.check_s3mg21_sdkconfig(self.USJ + "CONFIG_ESP_CONSOLE_UART_DEFAULT=y\n", m.S3MG21_USJ)
        with self.assertRaises(m.ReleaseError):
            m.check_s3mg21_sdkconfig(self.USJ)

    def test_the_rev11s_bootloader_and_elf_are_its_own_builds(self):
        m = release_images
        with self.assertRaisesRegex(m.ReleaseError, "zrh-s3-mg21-usj"):
            m.s3mg21_bootloader(spec=m.S3MG21_USJ)
        self.assertEqual(m.s3mg21_tables(m.S3MG21_USJ)[:2], ("target-s3mg21-usj", "target-safeboot-s3mg21-usj"))
        elfs = m.hub_elfs(False, False, s3mg21_usj_target=m.S3MG21_USJ_TARGET)
        self.assertEqual([(c, e.relative_to(m.ROOT).as_posix()) for c, e in elfs],
                         [("esp32s3", "target-s3mg21-usj/xtensa-esp32s3-espidf/release/zrh-s3-mg21-usj")])


class Mp10ImageTests(unittest.TestCase):
    GOOD = ('CONFIG_SPIRAM=y\nCONFIG_SPIRAM_MODE_OCT=y\nCONFIG_SPIRAM_IGNORE_NOTFOUND=y\n'
            'CONFIG_ESPTOOLPY_FLASHSIZE="16MB"\nCONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE=y\n'
            'CONFIG_ESP_CONSOLE_USB_SERIAL_JTAG=y\nCONFIG_ETH_USE_SPI_ETHERNET=y\n')

    def test_entry_is_installed_with_an_erase_over_usb(self):
        parts = release_images.partitions(release_images.ROOT / release_images.MP10_CSV)
        app_off, _ = parts[release_images.MP10_APP_PARTITION]
        f = lambda name, off, size=4096: {"name": name, "size": size, "sha256": "0" * 64, "offset": off}
        files = {"bootloader": f("zrh-mp10-0.7.3-bootloader.bin", 0x0, 20_000),
                 "partition_table": f("zrh-mp10-0.7.3-partitions.bin", 0x8000, 3072),
                 "otadata": f("zrh-mp10-0.7.3-otadata.bin", 0xE000, 0x2000),
                 "safeboot": f("zrh-safeboot-0.2.2-mp10.bin", 0x10000, 1_400_000)}
        e = release_images.mp10_entry("0.7.3", f("zrh-mp10-0.7.3-full.bin", 0, 16 << 20), files,
                                      f("zrh-mp10-0.7.3-app.bin", app_off, 3_000_000), "0.2.2")
        self.assertEqual((e["id"], e["firmware"], e["app_version"]),
                         ("sonoff-dongle-mp10", "zrh-mp10", "zrh-mp10-0.7.3"))
        self.assertNotIn("edition", e)  # the full edition
        self.assertEqual((e["chip"], e["layout"], e["psram"], e["flash_size"]),
                         ("esp32s3", "safeboot-16mb", "octal", "16MB"))
        self.assertEqual(e["features"], ["znp", "mqtt", "advanced", "ota", "ota-store", "catalog-fetch"])
        self.assertIs(e["experimental"], True)
        self.assertIs(e["hardware_tested"], True)
        self.assertIn("field-reported", e["hardware_status"])
        # The web flasher's erase-only install over the S3's USB-Serial-JTAG (the full image alone at 0x0); no
        # Improv (the port re-enumerates at the reset).
        self.assertIs(e["web_install"], True)
        self.assertIs(e["usb_erase"], True)
        self.assertNotIn("improv", e)
        self.assertEqual((e["flash"], e["files"]["full"]["offset"]), (["full"], 0))
        self.assertEqual(app_off, 0x200000)
        steps = " ".join(e["install_steps"])
        for want in ("hold the button", "read-flash 0 ALL mp10-a.bin", "erase-flash", "SONOFF Dongle Flasher",
                     "write-flash 0x0 zrh-mp10-0.7.3-full.bin", "0x0 zrh-mp10-0.7.3-bootloader.bin",
                     "0x10000 zrh-safeboot-0.2.2-mp10.bin", "0x200000 zrh-mp10-0.7.3-app.bin", "DIO_15",
                     "zrh-sonoff-dongle-mp10-XXXX", "docs/sonoff-dongle-mp10.md"):
            self.assertIn(want, steps)
        self.assertIn("CC2674P10", e["radio"])

    def test_its_sdkconfig_is_checked(self):
        release_images.check_mp10_sdkconfig(self.GOOD)
        for line in self.GOOD.splitlines():
            with self.subTest(missing=line), self.assertRaises(release_images.ReleaseError):
                release_images.check_mp10_sdkconfig(self.GOOD.replace(line + "\n", ""))

    def test_its_bootloader_comes_from_its_own_build(self):
        with self.assertRaises(release_images.ReleaseError):
            release_images.mp10_bootloader("target-does-not-exist")

    def test_its_elf_is_checked_for_s32c1i(self):
        elfs = release_images.hub_elfs(False, False, mp10_target="target-mp10")
        self.assertEqual([(c, e.relative_to(release_images.ROOT).as_posix()) for c, e in elfs],
                         [("esp32s3", "target-mp10/xtensa-esp32s3-espidf/release/zrh-mp10")])


class Pr2ImageTests(unittest.TestCase):
    GOOD = ('CONFIG_SPIRAM_MODE_OCT=y\nCONFIG_ESPTOOLPY_FLASHSIZE="16MB"\nCONFIG_ESP_COREDUMP_ENABLE_TO_NONE=y\n'
            "CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE=y\n")

    def test_sdkconfig_octal_16_mb_no_core_dump_writer_with_rollback(self):
        release_images.check_pr2_sdkconfig(self.GOOD)
        for bad in (self.GOOD.replace("MODE_OCT=y", "MODE_QUAD=y"), self.GOOD.replace("16MB", "8MB"),
                    self.GOOD.replace("TO_NONE=y", "TO_FLASH=y"), self.GOOD.replace("ROLLBACK_ENABLE=y", "ROLLBACK_ENABLE=n")):
            with self.subTest(bad=bad), self.assertRaises(release_images.ReleaseError):
                release_images.check_pr2_sdkconfig(bad)

    def test_its_build_check_wants_the_board_feature_octal_psram_and_no_core_dump(self):
        spec = release_images.PR2
        release_images.check_build(spec, list(spec["features"]), "octal", "none")
        self.assertIn("ota-store", spec["features"])
        self.assertNotIn("json-migration", spec["features"])
        for features, psram, coredump in [([f for f in spec["features"] if f != "board-pr2"], "octal", "none"),
                                          (list(spec["features"]), "quad", "none"),
                                          (list(spec["features"]), "octal", "flash"),
                                          ([f for f in spec["features"] if f != "ota-store"], "octal", "none")]:
            with self.subTest(features=features, psram=psram, coredump=coredump), self.assertRaises(release_images.ReleaseError):
                release_images.check_build(spec, features, psram, coredump)

    def test_entry_installs_the_16_mb_image_with_an_erase_on_the_gw90_table(self):
        parts = release_images.partitions(release_images.ROOT / release_images.PR2_CSV)
        self.assertEqual(parts, release_images.partitions(release_images.ROOT / release_images.GW90_CSV))
        app_off, _ = parts[release_images.PR2_APP_PARTITION]
        f = lambda name, off, size=4096: {"name": name, "size": size, "sha256": "0" * 64, "offset": off}
        files = {"bootloader": f("zrh-pr2-0.6.0-bootloader.bin", 0, 20_000),
                 "partition_table": f("zrh-pr2-0.6.0-partitions.bin", 0x8000, 3072),
                 "otadata": f("zrh-pr2-0.6.0-otadata.bin", 0xE000, 0x2000),
                 "safeboot": f("zrh-safeboot-0.1.1-pr2.bin", 0x10000, 811_000)}
        e = release_images.pr2_entry("0.6.0", f("zrh-pr2-0.6.0-full.bin", 0, 16 << 20), files,
                                     f("zrh-pr2-0.6.0-app.bin", app_off, 3_231_000), "0.1.1")
        self.assertEqual((e["id"], e["firmware"], e["app_version"]), ("sonoff-zbbridge-pr2", "zrh-pr2", "zrh-pr2-0.6.0"))
        self.assertEqual((e["chip"], e["layout"], e["psram"], e["flash_size"]), ("esp32s3", "safeboot-16mb", "octal", "16MB"))
        self.assertIs(e["web_install"], True)
        self.assertIs(e["usb_erase"], True)
        self.assertNotIn("improv", e)
        self.assertNotIn("match", e)
        self.assertEqual((e["flash"], e["files"]["full"]["offset"], e["files"]["bootloader"]["offset"]), (["full"], 0, 0))
        steps = " ".join(e["install_steps"])
        for want in ("read-flash 0 ALL pr2-a.bin", "zrh-pr2-0.6.0-full.bin", "0x10000", "0x200000", "docs/sonoff-zbbridge-pr2.md",
                     "zrh-sonoff-zbbridge-pr2-XXXX", "wifi set"):
            self.assertIn(want, steps)

    def test_its_elf_is_scanned_for_s32c1i(self):
        listed = release_images.hub_elfs(False, False, pr2_target=release_images.PR2_TARGET)
        self.assertEqual(listed, [("esp32s3", release_images.ROOT / "target-pr2/xtensa-esp32s3-espidf/release/tbr-hub")])
        listed = release_images.hub_elfs(False, False, pr2_target=release_images.PR2_TARGET,
                                         pr2_matter_target=release_images.PR2_MATTER_TARGET)
        self.assertEqual(listed[1], ("esp32s3", release_images.ROOT / "target-pr2-matter/xtensa-esp32s3-espidf/release/tbr-hub"))


class Pr2MatterImageTests(unittest.TestCase):
    def test_sdkconfig_is_zrh_pr2s_with_ipv6(self):
        good = Pr2ImageTests.GOOD + "CONFIG_LWIP_IPV6=y\n"
        release_images.check_pr2_matter_sdkconfig(good)
        for bad in (Pr2ImageTests.GOOD, good.replace("MODE_OCT=y", "MODE_QUAD=y")):
            with self.subTest(bad=bad), self.assertRaises(release_images.ReleaseError):
                release_images.check_pr2_matter_sdkconfig(bad)

    def test_its_build_check_wants_the_matter_bridge_on_zrh_pr2s_features(self):
        spec = release_images.PR2_MATTER
        self.assertEqual(sorted(spec["features"]), sorted(release_images.PR2["features"] + ["matter-bridge"]))
        release_images.check_build(spec, list(spec["features"]), "octal", "none")
        for spec, features in ((spec, release_images.PR2["features"]), (release_images.PR2, spec["features"])):
            with self.subTest(board=spec["id"]), self.assertRaises(release_images.ReleaseError):
                release_images.check_build(spec, list(features), "octal", "none")

    def test_entry_is_its_own_channel_on_zrh_pr2s_parts(self):
        app_off, _ = release_images.partitions(release_images.ROOT / release_images.PR2_CSV)[release_images.PR2_APP_PARTITION]
        f = lambda name, off, size=4096: {"name": name, "size": size, "sha256": "0" * 64, "offset": off}
        files = {"bootloader": f("zrh-pr2-0.6.0-bootloader.bin", 0, 20_000),
                 "partition_table": f("zrh-pr2-0.6.0-partitions.bin", 0x8000, 3072),
                 "otadata": f("zrh-pr2-0.6.0-otadata.bin", 0xE000, 0x2000),
                 "safeboot": f("zrh-safeboot-0.1.1-pr2.bin", 0x10000, 811_000)}
        plain = release_images.pr2_entry("0.6.0", f("zrh-pr2-0.6.0-full.bin", 0, 16 << 20), files,
                                         f("zrh-pr2-0.6.0-app.bin", app_off, 3_231_000), "0.1.1")
        e = release_images.pr2_entry("0.6.0", f("zrh-pr2-matter-0.6.0-full.bin", 0, 16 << 20), files,
                                     f("zrh-pr2-matter-0.6.0-app.bin", app_off, 3_984_000), "0.1.1", matter=True)
        self.assertEqual((e["id"], e["firmware"], e["app_version"], e["edition"]),
                         ("sonoff-zbbridge-pr2-matter", "zrh-pr2-matter", "zrh-pr2-matter-0.6.0", "matter"))
        self.assertNotIn("edition", plain)
        self.assertIn("matter-bridge", e["features"])
        self.assertIs(e["experimental"], True)
        self.assertIn("(experimental: Matter, test certificates; HA needs test-net DCL)", e["title"])
        for role in release_images.PR2_SHARED:
            self.assertEqual(e["files"][role], plain["files"][role])
        self.assertEqual((e["flash"], e["files"]["full"]["name"], e["files"]["app"]["name"]),
                         (["full"], "zrh-pr2-matter-0.6.0-full.bin", "zrh-pr2-matter-0.6.0-app.bin"))
        for key in ("chip", "chip_family", "layout", "psram", "flash_size", "web_install", "usb_erase", "radio"):
            self.assertEqual(e[key], plain[key], key)
        text = " ".join(e["install_steps"]) + e["note"] + e["hardware_status"]
        for want in ("test-net DCL", "Add Anyway", "Google Home Developer Console", "0xFFF1", "own update channel",
                     "upload the other image's app file", "not certified", "zrh-pr2-matter-0.6.0-full.bin",
                     "Settings › Apps › Matter Server › Configuration", "enable_test_net_dcl", "\"Last good\"",
                     "previous channel's last good release"):
            self.assertIn(want, text)


class ElfTests(unittest.TestCase):
    def test_the_app_image_names_the_elf_it_was_made_from(self):
        with tempfile.TemporaryDirectory() as tmp:
            elf = Path(tmp, "tbr-hub")
            elf.write_bytes(b"\x7fELF built")
            image = bytearray(0x100)
            image[release_images.APP_ELF_SHA256:release_images.APP_ELF_SHA256 + 32] = bytes.fromhex(release_images.sha256(elf))
            self.assertEqual(release_images.check_elf("b", bytes(image), elf), release_images.sha256(elf))
            elf.write_bytes(b"\x7fELF rebuilt")
            with self.assertRaises(release_images.ReleaseError):
                release_images.check_elf("b", bytes(image), elf)

    def test_the_matter_bridge_only_in_zrh_pr2_matter_and_all_of_it_there(self):
        bridge = (b"_ZN7tbr_hub6matter13matter_thread17h0", b"_ZN10hub_matter2dm2Dm3new",
                  b"_ZN19rs_matter_node_core11test_device")
        with tempfile.TemporaryDirectory() as tmp:
            elf = Path(tmp, "tbr-hub")

            def image(body: bytes) -> bytes:
                elf.write_bytes(b"\x7fELF " + body)
                out = bytearray(0x100)
                out[release_images.APP_ELF_SHA256:release_images.APP_ELF_SHA256 + 32] = bytes.fromhex(
                    release_images.sha256(elf))
                return bytes(out)

            for symbols in bridge:
                with self.subTest(symbols=symbols), self.assertRaisesRegex(release_images.ReleaseError, "has the Matter bridge"):
                    release_images.check_elf("zrh-pr2", image(symbols), elf)
            for symbols in (b"", bridge[0], bridge[1] + bridge[2]):
                with self.subTest(symbols=symbols), self.assertRaisesRegex(release_images.ReleaseError, "lacks the Matter bridge"):
                    release_images.check_elf("zrh-pr2-matter", image(symbols), elf, matter=True)
            release_images.check_elf("zrh-pr2-matter", image(b" ".join(bridge)), elf, matter=True)

    @unittest.skipUnless(shutil.which("zstd"), "zstd not installed")
    def test_elf_archive_holds_every_elf_and_their_sums_reproducibly(self):
        with tempfile.TemporaryDirectory() as tmp:
            a, b = Path(tmp, "a"), Path(tmp, "b")
            a.write_bytes(b"\x7fELF a" * 1000)
            b.write_bytes(b"\x7fELF b")
            out = Path(tmp, "dist")
            out.mkdir()
            elfs = [("zrh-donglem-0.5.0.elf", b), ("tbr-hub-0.5.0-8mb-opi.elf", a)]
            entry = release_images.elf_archive(elfs, out, "0.5.0", 1_700_000_000)
            self.assertEqual([p.name for p in out.iterdir()], ["zigbee-rs-hub-0.5.0-elf.tar.zst"], "no temporary tar left")
            self.assertEqual(entry["name"], "zigbee-rs-hub-0.5.0-elf.tar.zst")
            self.assertEqual(entry["elf_sha256"], {"tbr-hub-0.5.0-8mb-opi.elf": release_images.sha256(a), "zrh-donglem-0.5.0.elf": release_images.sha256(b)})
            first = (out / entry["name"]).read_bytes()
            self.assertEqual(release_images.elf_archive(elfs, out, "0.5.0", 1_700_000_000)["sha256"], entry["sha256"])
            self.assertEqual((out / entry["name"]).read_bytes(), first)
            tar = subprocess.run(["zstd", "-dc", str(out / entry["name"])], capture_output=True, check=True).stdout
            with tarfile.open(fileobj=io.BytesIO(tar)) as t:
                self.assertEqual(t.getnames(), ["ELF-SHA256SUMS", "tbr-hub-0.5.0-8mb-opi.elf", "zrh-donglem-0.5.0.elf"])
                self.assertEqual(t.extractfile("tbr-hub-0.5.0-8mb-opi.elf").read(), a.read_bytes())
                sums = t.extractfile("ELF-SHA256SUMS").read().decode()
                self.assertIn(f"{release_images.sha256(b)}  zrh-donglem-0.5.0.elf\n", sums)
                self.assertTrue(all(m.mtime == 1_700_000_000 and m.uid == 0 and m.uname == "" for m in t.getmembers()))


if __name__ == "__main__":
    unittest.main()


class TrustTests(unittest.TestCase):
    """The release keys of keys/ in the manifest and in every updater's trust marker
    (hub_update::release::TRUST_MARKER), with throwaway keys made here."""

    @staticmethod
    def image(keys):
        img = bytearray(b"\xe9" + bytes(0x200))
        marker = bytearray(release_images.TRUST_MAGIC + bytes(4) + bytes(64))
        for slot, k in enumerate(keys):
            if k:
                marker[12] |= 1 << slot
                marker[16 + 32 * slot:48 + 32 * slot] = k
        img[release_images.TRUST_OFFSET:release_images.TRUST_OFFSET + len(marker)] = marker
        return bytes(img)

    def keys_dir(self, *raw):
        import base64
        root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, root)
        (root / "keys").mkdir()
        for name, k in zip(release_images.KEY_FILES, raw):
            if k:
                der = release_images.SPKI_ED25519 + k
                (root / name).write_text("-----BEGIN PUBLIC KEY-----\n" + base64.b64encode(der).decode() + "\n-----END PUBLIC KEY-----\n")
        return root

    def test_the_updater_carries_the_keys_of_keys_dir(self):
        cur, nxt = bytes(range(32)), bytes(range(32, 64))
        keys = release_images.release_keys(self.keys_dir(cur, nxt))
        self.assertEqual(keys, [cur, nxt])
        release_images.check_trust("u.bin", self.image([cur, nxt]), keys)
        # Keyless (keys/ empty): a marker without keys is still required.
        none = release_images.release_keys(self.keys_dir())
        self.assertEqual(none, [None, None])
        release_images.check_trust("u.bin", self.image([None, None]), none)
        for img, want in [(self.image([cur, None]), keys), (self.image([None, None]), keys),
                          (b"\xe9" + bytes(0x200), none), (self.image([cur, nxt]), none)]:
            with self.subTest(want=want), self.assertRaises(release_images.ReleaseError):
                release_images.check_trust("u.bin", img, want)

    def test_a_key_file_of_another_type_is_refused(self):
        root = self.keys_dir()
        (root / release_images.KEY_FILES[0]).write_text("-----BEGIN PUBLIC KEY-----\nAAAA\n-----END PUBLIC KEY-----\n")
        with self.assertRaises(release_images.ReleaseError):
            release_images.release_keys(root)

    def test_channels(self):
        self.assertEqual([release_images.channel(v) for v in ("0.6.0", "0.6.0-rc.1", "0.6.0-beta.2", "0.6.0-dev.3", "0.6.0-dev")],
                         ["stable", "prerelease", "prerelease", "dev", "dev"])


class AddLinuxTests(unittest.TestCase):
    def test_the_binaries_join_the_manifest_and_the_sums(self):
        import hashlib
        import json
        root = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, root)
        out, linux = root / "dist", root / "linux"
        out.mkdir()
        linux.mkdir()
        (out / "release-manifest.json").write_text(json.dumps({"version": "0.6.0", "extra_files": [], "boards": []}))
        (out / "a.bin").write_bytes(b"a")
        (out / "compat-passport.json").write_text("{}")
        arches = ["x86_64", "aarch64", "armv6", "armv7", "mipsel"]
        for arch in arches:
            (linux / f"zigbee-rs-hub-{arch}").write_bytes(arch.encode())
        self.assertEqual(release_images.add_linux(out, linux, "0.6.0"), arches)
        # Into the full manifest; the signed one names it (and so covers them).
        m = release_images.load_manifest(out / "release-manifest.json")
        names = [f["name"] for f in m["extra_files"]]
        self.assertIn("zigbee-rs-hub-0.6.0-linux-mipsel", names)
        # The passport, made after the manifest, is listed too: the signature covers it.
        passport = next(f for f in m["extra_files"] if f["name"] == "compat-passport.json")
        self.assertEqual(passport["sha256"], hashlib.sha256(b"{}").hexdigest())
        sums = dict(reversed(l.split("  ")) for l in (out / "SHA256SUMS").read_text().splitlines())
        self.assertEqual(sums["release-manifest.json"], hashlib.sha256((out / "release-manifest.json").read_bytes()).hexdigest())
        for arch in ("armv6", "armv7"):
            name = f"zigbee-rs-hub-0.6.0-linux-{arch}"
            digest = hashlib.sha256(arch.encode()).hexdigest()
            self.assertEqual(sums[name], digest)
            self.assertEqual(next(f["sha256"] for f in m["extra_files"] if f["name"] == name), digest)
            src = linux / f"zigbee-rs-hub-{arch}"
            src.unlink()
            with self.assertRaisesRegex(release_images.ReleaseError, f"no {arch} binary"):
                release_images.add_linux(out, linux, "0.6.0")
            src.write_bytes(arch.encode())


class ManifestSplitTests(unittest.TestCase):
    """The signed manifest the deployed updaters read whole, and the full one it names."""

    @staticmethod
    def full(boards: int, note: str = "") -> dict:
        def f(name, offset=None):
            e = {"name": name, "size": 1000, "sha256": "ab" * 32}
            return e if offset is None else {**e, "offset": offset}
        return {
            "schema": 1, "product": "zigbee-rs-hub", "name": "zigbee-rs hub", "repository": "faronov/zigbee-rs-hub",
            "tag": "hub-v0.7.1", "version": "0.7.1", "prerelease": False, "channel": "stable", "commit": "c" * 40,
            "build_id": "c" * 16, "date": "2026-12-15T00:00:00Z", "zrhp": None, "components": {"x": "1"},
            "toolchain": {}, "extra_files": [{"role": "Linux x86_64 static binary", **f("linux")}],
            "trust": {"release_keys": ["0011223344556677"]},
            "boards": [{
                "id": f"board-{i}", "title": "A board", "product": "zigbee-rs-hub", "firmware": "zrh-gw90",
                "edition": "lite", "chip_family": "ESP32", "chip": "esp32", "flash_size": "16MB", "psram": None,
                "features": ["lite"], "app_version": "zrh-gw90-0.7.1", "safeboot_version": "zrh-safeboot-0.2.1",
                "layout": "safeboot-16mb", "experimental": True, "hardware_tested": False, "fw_update": None,
                "note": note, "install_steps": [note], "radio": note, "flash": ["full"],
                "files": {"app": {**f(f"app-{i}.bin", 0x200000), "partition": "app", "use": "ota_0"},
                          "full": f(f"full-{i}.bin", 0)},
            } for i in range(boards)],
        }

    def test_the_signed_manifest_keeps_what_its_readers_need_and_names_the_full_one(self):
        import hashlib
        import json
        out = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, out)
        full = self.full(15, note="x" * 2000)
        size = release_images.write_manifests(out, full)
        raw = (out / "release-manifest.json").read_bytes()
        self.assertEqual(size, len(raw))
        self.assertLess(size, release_images.UPDATER_MANIFEST_MAX)
        lean = json.loads(raw)
        # What the deployed updaters read (hub_update::release::manifest_board), HA and the hub: unchanged.
        for k in ("tag", "version", "repository", "channel", "trust"):
            self.assertEqual(lean[k], full[k])
        b = lean["boards"][3]
        self.assertEqual(b["files"], {"app": {k: v for k, v in full["boards"][3]["files"]["app"].items() if k != "use"}})
        for k in ("id", "app_version", "firmware", "features", "psram", "edition", "fw_update"):
            self.assertEqual(b[k], full["boards"][3][k])
        self.assertNotIn("note", b)
        self.assertNotIn("install_steps", b)
        # The full manifest: everything, named with its size and SHA-256 (the signature covers it).
        data = (out / "release-manifest-full.json").read_bytes()
        self.assertEqual(json.loads(data), full)
        self.assertEqual(lean["extra_files"], [{"role": "full release manifest", "name": "release-manifest-full.json",
                                                "size": len(data), "sha256": hashlib.sha256(data).hexdigest()}])
        self.assertEqual(release_images.load_manifest(out / "release-manifest.json"), full)
        # A full manifest that is not the one named is refused.
        (out / "release-manifest-full.json").write_bytes(data + b" ")
        with self.assertRaises(release_images.ReleaseError):
            release_images.load_manifest(out / "release-manifest.json")

    def test_a_signed_manifest_the_deployed_updaters_cannot_hold_is_refused(self):
        out = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, out)
        # Within 32 KiB the updater's doubling buffer stops at one 32 KiB block; beyond, it asks for 64 KiB.
        with self.assertRaisesRegex(release_images.ReleaseError, "deployed updaters"):
            release_images.write_manifests(out, self.full(200))
        self.assertFalse((out / "release-manifest.json").exists())
