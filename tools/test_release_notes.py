import importlib.util
import json
from pathlib import Path
import unittest

spec = importlib.util.spec_from_file_location("release_notes", Path(__file__).resolve().parent / "release-notes.py")
release_notes = importlib.util.module_from_spec(spec)
spec.loader.exec_module(release_notes)

CHANGELOG = """# Changelog

Intro text.

## 0.4.0-rc.1

Release candidate notes.

## [0.3.0] - 2026-11-25

### Highlights

- Crash fix.

## 0.2.0

Old.
"""


def entry(name, offset):
    return {"name": name, "size": 4096, "sha256": "0" * 64, "offset": offset}


MANIFEST = {
    "version": "0.3.0", "tag": "hub-v0.3.0", "repository": "faronov/zigbee-rs-hub", "commit": "a" * 40,
    "zrhp": {"protocol": "1.0"}, "components": {"tbr-bridge (bridge mode)": "0.2.4", "ESP-IDF": "v5.5.1"},
    "extra_files": [{"name": "tbr-bridge-0.2.4-app.bin", "role": "tbr-bridge app"}],
    "boards": [
        {"id": "thread-br-s3-hub-8mb", "title": "TBR S3 (8 MB)", "layout": "partitions-8mb",
         "files": {"merged": entry("tbr-hub-0.3.0-8mb-merged.bin", 0), "app": entry("tbr-hub-0.3.0-8mb-app.bin", 0x20000)}},
        {"id": "sonoff-dongle-max", "title": "SONOFF Dongle Max", "layout": "sonoff-dongle-m-stock",
         "web_install": False, "hardware_status": "bring-up tested; full hub HIL pending",
         "precheck": ["esptool --chip esp32 --port <PORT> read-flash 0x5C000 0x2000 otadata.bin",
                      "esptool --chip esp32 --port <PORT> read-flash 0x660000 0x100 ota1.bin", "python3 -c CHECK"],
         "files": {"app": entry("zrh-donglem-0.3.0-app.bin", 0x660000),
                   "otadata_ota1": entry("zrh-donglem-0.3.0-otadata-ota1.bin", 0x5D000)}},
    ],
}


class BoardIdTests(unittest.TestCase):
    def test_the_board_ids_it_writes_notes_for_are_the_registrys_images(self):
        """The release ids are the images' (boards/images, RFC 0001): a renamed image must not drop its notes."""
        data = json.loads((Path(__file__).resolve().parent.parent / "boards/generated/images.json").read_text())
        ids = {i["id"] for i in data["images"]}
        for name in ("ZBBP_ID", "GW90_ID", "GW03_ID", "S3MG21_ID", "PR2_ID", "PR2_MATTER_ID"):
            self.assertIn(getattr(release_notes, name), ids, name)
        self.assertLessEqual(set(release_notes.HMG01_IDS), ids)
        self.assertLessEqual({"sonoff-dongle-max", "sonoff-dongle-max-devtools"}, ids)


class ChangelogTests(unittest.TestCase):
    def test_section_of_the_version_and_of_the_base_version_for_a_prerelease(self):
        self.assertEqual(release_notes.changelog_section(CHANGELOG, "0.3.0"), "### Highlights\n\n- Crash fix.")
        self.assertEqual(release_notes.changelog_section(CHANGELOG, "0.3.0-rc.2"), "### Highlights\n\n- Crash fix.")
        self.assertEqual(release_notes.changelog_section(CHANGELOG, "0.4.0-rc.1"), "Release candidate notes.")
        self.assertIsNone(release_notes.changelog_section(CHANGELOG, "0.4.0"))
        self.assertIsNone(release_notes.changelog_section(CHANGELOG, "0.3"))

    def test_a_tagged_release_needs_its_section(self):
        with self.assertRaisesRegex(release_notes.NotesError, "no section for 0.3.0"):
            release_notes.notes(MANIFEST, "## 0.2.0\n\nOld.\n", require=True)
        self.assertIn("## Install", release_notes.notes(MANIFEST, None, require=False))


class NotesTests(unittest.TestCase):
    def test_changelog_first_then_the_asset_table_and_the_dongle_usb_parts(self):
        text = release_notes.notes(MANIFEST, CHANGELOG, require=True)
        self.assertLess(text.index("- Crash fix."), text.index("## Install"))
        self.assertIn("| TBR S3 (8 MB) | `partitions-8mb` | `tbr-hub-0.3.0-8mb-merged.bin` | "
                      "`tbr-hub-0.3.0-8mb-app.bin` at 0x20000 |", text)
        # The dongle is never a row of the full-flash-image table, and its USB parts are written app first.
        self.assertNotIn("| SONOFF Dongle Max |", text)
        app = text.index("write-flash 0x660000 zrh-donglem-0.3.0-app.bin")
        self.assertLess(app, text.index("write-flash 0x5D000 zrh-donglem-0.3.0-otadata-ota1.bin"))
        # The otadata check comes before both routes (the web console's and USB's writes).
        check = text.index("read-flash 0x5C000 0x2000 otadata.bin\n"
                           "esptool --chip esp32 --port <PORT> read-flash 0x660000 0x100 ota1.bin\npython3 -c CHECK")
        self.assertLess(check, text.index("**SONOFF's web console**"))
        self.assertLess(check, app)
        self.assertIn("experimental: bring-up tested; full hub HIL pending", text)
        # The Home Assistant integration: its own repository and the release to use.
        ha, v = "https://github.com/faronov/ha-zigbee-rs-hub", release_notes.HA_INTEGRATION_VERSION
        self.assertIn(f"**Home Assistant integration:** install via HACS from [faronov/ha-zigbee-rs-hub]({ha}) "
                      f"(HACS > Custom repositories, type Integration), version [{v}]({ha}/releases/tag/v{v})",
                      text)
        self.assertNotIn("erase-flash", text)
        self.assertIn("`tbr-bridge-0.2.4-app.bin`: tbr-bridge app.", text)
        # The Linux hub: binaries, the image of this version, the add-on.
        self.assertIn("`zigbee-rs-hub-0.3.0-linux-<arch>`", text)
        self.assertIn("`ghcr.io/faronov/zigbee-rs-hub:0.3.0`", text)

    def test_developer_edition_rows_and_note(self):
        dev = {"id": "thread-br-s3-hub-8mb-devtools", "title": "TBR S3 (8 MB), Developer edition (devtools)",
               "layout": "partitions-8mb", "edition": "devtools",
               "files": {"merged": entry("tbr-hub-0.3.0-8mb-devtools-merged.bin", 0),
                         "app": entry("tbr-hub-0.3.0-8mb-devtools-app.bin", 0x20000)}}
        text = release_notes.notes({**MANIFEST, "boards": MANIFEST["boards"] + [dev]}, CHANGELOG, require=True)
        self.assertIn("| TBR S3 (8 MB), Developer edition (devtools) | `partitions-8mb` | "
                      "`tbr-hub-0.3.0-8mb-devtools-merged.bin` |", text)
        self.assertIn("**Developer edition** (`-8mb-devtools` files", text)
        self.assertNotIn("Developer edition", release_notes.notes(MANIFEST, CHANGELOG, require=True))

    def test_release_without_the_dongle(self):
        m = {**MANIFEST, "boards": MANIFEST["boards"][:1]}
        self.assertNotIn("Dongle Max", release_notes.notes(m, CHANGELOG, require=True))

    def test_lite_edition_part_says_untested_and_names_its_files(self):
        lite = [{"id": f"hmg01-plus{s}", "firmware": f"zrh-lite{s}", "edition": "lite", "web_install": False,
                 "radio": f"radio{s}", "files": {
                     "full": entry(f"zrh-lite{s}-0.5.0-full.bin", 0), "app": entry(f"zrh-lite{s}-0.5.0-app.bin", 0xF0000),
                     "bootloader": entry("zrh-lite-0.5.0-bootloader.bin", 0x1000),
                     "partition_table": entry("zrh-lite-0.5.0-partitions.bin", 0x8000),
                     "otadata": entry("zrh-lite-0.5.0-otadata.bin", 0xE000),
                     "safeboot": entry("zrh-safeboot-0.1.0-lite.bin", 0x10000)}}
                for s in ("", "-znp")]
        text = release_notes.notes({**MANIFEST, "boards": MANIFEST["boards"] + lite}, CHANGELOG, require=True)
        part = text[text.index("## HamGeek HMG-01 Plus"):]
        self.assertIn("untested on hardware", part.splitlines()[0])
        for name in ("zrh-lite-0.5.0-full.bin", "zrh-lite-znp-0.5.0-full.bin", "zrh-lite-0.5.0-app.bin` at 0xF0000",
                     "zrh-lite-znp-0.5.0-app.bin", "zrh-lite-0.5.0-bootloader.bin` (0x1000)",
                     "zrh-lite-0.5.0-partitions.bin` (0x8000)", "zrh-lite-0.5.0-otadata.bin` (0xE000)",
                     "zrh-safeboot-0.1.0-lite.bin` (0x10000)", "write-flash 0x0 zrh-lite-0.5.0-full.bin", "its updater"):
            self.assertIn(name, part)
        self.assertNotIn("zrh-lite", text[:text.index("## HamGeek HMG-01 Plus")], "not in the web flasher's table")
        self.assertNotIn("HMG-01", release_notes.notes(MANIFEST, CHANGELOG, require=True))

    def test_the_zigbee_bridge_pro_gets_its_own_part_never_the_hmg01_parts(self):
        hmg = {"id": "hmg01-plus-znp", "firmware": "zrh-lite-znp", "edition": "lite", "radio": "z-stack", "files": {
            "full": entry("zrh-lite-znp-0.5.0-full.bin", 0), "app": entry("zrh-lite-znp-0.5.0-app.bin", 0xF0000),
            "bootloader": entry("zrh-lite-0.5.0-bootloader.bin", 0x1000),
            "safeboot": entry("zrh-safeboot-0.1.0-lite.bin", 0x10000)}}
        zbbp = {"id": "zbbridge-pro", "firmware": "zrh-zbbp", "edition": "lite", "web_install": False, "radio": "z-stack",
                "files": {"full": entry("zrh-zbbp-0.5.0-full.bin", 0), "app": entry("zrh-zbbp-0.5.0-app.bin", 0xF0000),
                          "bootloader": entry("zrh-zbbp-0.5.0-bootloader.bin", 0x1000),
                          "partition_table": entry("zrh-zbbp-0.5.0-partitions.bin", 0x8000),
                          "otadata": entry("zrh-zbbp-0.5.0-otadata.bin", 0xE000),
                          "safeboot": entry("zrh-safeboot-0.1.0-zbbp.bin", 0x10000)}}
        for boards in ([hmg, zbbp], [zbbp]):
            text = release_notes.notes({**MANIFEST, "boards": MANIFEST["boards"] + boards}, CHANGELOG, require=True)
            part = text[text.index("## SONOFF Zigbee Bridge Pro"):]
            part = part[:part.find("\n`tbr-bridge")]
            self.assertIn("field-tested", part.splitlines()[0])
            self.assertIn("docs/zbbridge-pro.md", part)
            for name in ("zrh-zbbp-0.5.0-full.bin", "zrh-zbbp-0.5.0-bootloader.bin` (0x1000)",
                         "zrh-safeboot-0.1.0-zbbp.bin` (0x10000)", "zrh-zbbp-0.5.0-app.bin` (0xF0000)", "J3"):
                self.assertIn(name, part)
            # The HMG-01 Plus's bootloader and updater (its Ethernet on this board's radio pins, zrh-lite- images
            # only) never go with zrh-zbbp.
            self.assertNotIn("zrh-lite", part)
            self.assertNotIn("-lite.bin", part)
            if hmg in boards:
                hmg_part = text[text.index("## HamGeek HMG-01 Plus"):text.index("## SONOFF Zigbee Bridge Pro")]
                self.assertNotIn("zbbp", hmg_part)
            else:
                self.assertNotIn("## HamGeek HMG-01 Plus", text)

    def test_the_gw03_gets_its_own_part_with_its_radio_prerequisite(self):
        gw03 = {"id": "eachen-zb-gw03", "firmware": "zrh-gw03", "edition": "lite", "web_install": False,
                "radio": "EmberZNet 6.7 or newer (EZSP 8)", "files": {
                    "full": entry("zrh-gw03-0.6.0-full.bin", 0), "app": entry("zrh-gw03-0.6.0-app.bin", 0xF0000),
                    "bootloader": entry("zrh-gw03-0.6.0-bootloader.bin", 0x1000),
                    "partition_table": entry("zrh-gw03-0.6.0-partitions.bin", 0x8000),
                    "otadata": entry("zrh-gw03-0.6.0-otadata.bin", 0xE000),
                    "safeboot": entry("zrh-safeboot-0.1.2-gw03.bin", 0x10000)}}
        text = release_notes.notes({**MANIFEST, "boards": MANIFEST["boards"] + [gw03]}, CHANGELOG, require=True)
        part = text[text.index("## eWeLink ZB-GW03"):]
        part = part[:part.find("\n`tbr-bridge")]
        self.assertIn("field-tested", part.splitlines()[0])
        for name in ("docs/zb-gw03.md", "Tasmota's 6.7.8, EZSP 8", "CoolKit's 7.4.5", "debug pads", "zrh-gw03-0.6.0-bootloader.bin` (0x1000)",
                     "zrh-safeboot-0.1.2-gw03.bin` (0x10000)", "zrh-gw03-0.6.0-app.bin` (0xF0000)",
                     "read-flash 0 0x400000 gw03-esp32-a.bin", "write-flash 0x0 zrh-gw03-0.6.0-full.bin"):
            self.assertIn(name, part)
        # Neither in the S3 table nor in the HMG-01 Plus's part.
        self.assertNotIn("zrh-gw03", text[:text.index("## eWeLink ZB-GW03")])
        self.assertNotIn("## HamGeek HMG-01 Plus", text)

    def test_the_mp10_gets_its_own_part_with_its_s3_files(self):
        mp10 = {"id": "sonoff-dongle-mp10", "firmware": "zrh-mp10", "web_install": True, "usb_erase": True,
                "radio": "SONOFF's Z-Stack 3.x.0 ZNP coordinator on the CC2674P10",
                "files": {"full": entry("zrh-mp10-0.7.3-full.bin", 0), "app": entry("zrh-mp10-0.7.3-app.bin", 0x200000),
                          "bootloader": entry("zrh-mp10-0.7.3-bootloader.bin", 0x0),
                          "partition_table": entry("zrh-mp10-0.7.3-partitions.bin", 0x8000),
                          "otadata": entry("zrh-mp10-0.7.3-otadata.bin", 0xE000),
                          "safeboot": entry("zrh-safeboot-0.2.2-mp10.bin", 0x10000)}}
        text = release_notes.notes({**MANIFEST, "boards": MANIFEST["boards"] + [mp10]}, CHANGELOG, require=True)
        part = text[text.index("## SONOFF Dongle-MP10"):]
        for name in ("docs/sonoff-dongle-mp10.md", "CC2674P10", "USB-Serial-JTAG", "factory image",
                     "zrh-mp10-0.7.3-bootloader.bin` (0x0)", "zrh-safeboot-0.2.2-mp10.bin` (0x10000)",
                     "zrh-mp10-0.7.3-app.bin` (0x200000)", "write-flash 0x0 zrh-mp10-0.7.3-full.bin"):
            self.assertIn(name, part)
        self.assertNotIn("zrh-mp10", text[:text.index("## SONOFF Dongle-MP10")])

    def test_the_s3mg21_gets_its_own_part_with_its_s3_files(self):
        s3mg21 = {"id": "s3-mg21", "firmware": "zrh-s3-mg21", "web_install": True, "usb_erase": True,
                  "radio": "an EmberZNet NCP (EZSP 8 to 18)", "files": {
                      "full": entry("zrh-s3-mg21-0.7.2-full.bin", 0), "app": entry("zrh-s3-mg21-0.7.2-app.bin", 0xE0000),
                      "bootloader": entry("zrh-s3-mg21-0.7.2-bootloader.bin", 0x0),
                      "partition_table": entry("zrh-s3-mg21-0.7.2-partitions.bin", 0x8000),
                      "otadata": entry("zrh-s3-mg21-0.7.2-otadata.bin", 0xE000),
                      "safeboot": entry("zrh-safeboot-0.2.1-s3mg21.bin", 0x10000)}}
        text = release_notes.notes({**MANIFEST, "boards": MANIFEST["boards"] + [s3mg21]}, CHANGELOG, require=True)
        part = text[text.index("## Egony S3-MG21"):]
        part = part[:part.find("\n`tbr-bridge")]
        self.assertIn("untested on hardware", part.splitlines()[0])
        for name in ("docs/egony-s3-mg21.md", "EZSP 8 to 18", "CH340C", "BOOT", "zrh-s3-mg21-0.7.2-bootloader.bin` (0x0)",
                     "zrh-safeboot-0.2.1-s3mg21.bin` (0x10000)", "zrh-s3-mg21-0.7.2-app.bin` (0xE0000)",
                     "esptool --chip esp32s3", "write-flash 0x0 zrh-s3-mg21-0.7.2-full.bin"):
            self.assertIn(name, part)
        # Not in the Thread BR board's table (no merged image).
        self.assertNotIn("zrh-s3-mg21", text[:text.index("## Egony S3-MG21")])

    def test_the_s3mg21_usj_gets_its_own_part_with_its_usb_console(self):
        usj = {"id": "s3-mg21-usj", "firmware": "zrh-s3-mg21-usj", "web_install": True, "usb_erase": True,
               "radio": "an EmberZNet NCP (EZSP 8 to 18)", "files": {
                   "full": entry("zrh-s3-mg21-usj-0.7.2-full.bin", 0),
                   "app": entry("zrh-s3-mg21-usj-0.7.2-app.bin", 0xE0000),
                   "bootloader": entry("zrh-s3-mg21-usj-0.7.2-bootloader.bin", 0x0),
                   "partition_table": entry("zrh-s3-mg21-usj-0.7.2-partitions.bin", 0x8000),
                   "otadata": entry("zrh-s3-mg21-usj-0.7.2-otadata.bin", 0xE000),
                   "safeboot": entry("zrh-safeboot-0.2.1-s3mg21-usj.bin", 0x10000)}}
        text = release_notes.notes({**MANIFEST, "boards": MANIFEST["boards"] + [usj]}, CHANGELOG, require=True)
        part = text[text.index("## Egony S3-MG21 on a V5LAN rev1.1S"):]
        part = part[:part.find("\n`tbr-bridge")]
        self.assertIn("field-reported", part.splitlines()[0])
        for name in ("docs/egony-s3-mg21.md#v5lan-rev11s-without-the-ch340c", "no CH340C", "USB-Serial-JTAG",
                     "zrh-s3-mg21-usj-xxxx", "zrh-safeboot-0.2.1-s3mg21-usj.bin` (0x10000)",
                     "zrh-s3-mg21-usj-0.7.2-app.bin` (0xE0000)", "write-flash 0x0 zrh-s3-mg21-usj-0.7.2-full.bin"):
            self.assertIn(name, part)
        self.assertNotIn("zrh-s3-mg21-usj", text[:text.index("## Egony S3-MG21 on a V5LAN rev1.1S")])

    def test_the_gw90_gets_its_own_part_with_its_16_mb_files(self):
        hmg = {"id": "hmg01-plus-znp", "firmware": "zrh-lite-znp", "edition": "lite", "radio": "z-stack", "files": {
            "full": entry("zrh-lite-znp-0.5.0-full.bin", 0), "app": entry("zrh-lite-znp-0.5.0-app.bin", 0xF0000),
            "bootloader": entry("zrh-lite-0.5.0-bootloader.bin", 0x1000),
            "safeboot": entry("zrh-safeboot-0.1.0-lite.bin", 0x10000)}}
        gw90 = {"id": "avatto-gw90", "firmware": "zrh-gw90", "edition": "lite", "web_install": True, "usb_erase": True,
                "radio": "z-stack", "files": {
                    "full": entry("zrh-gw90-0.5.0-full.bin", 0), "app": entry("zrh-gw90-0.5.0-app.bin", 0x200000),
                    "bootloader": entry("zrh-gw90-0.5.0-bootloader.bin", 0x1000),
                    "partition_table": entry("zrh-gw90-0.5.0-partitions.bin", 0x8000),
                    "otadata": entry("zrh-gw90-0.5.0-otadata.bin", 0xE000),
                    "safeboot": entry("zrh-safeboot-0.1.0-gw90.bin", 0x10000)}}
        text = release_notes.notes({**MANIFEST, "boards": MANIFEST["boards"] + [hmg, gw90]}, CHANGELOG, require=True)
        part = text[text.index("## AVATTO GW90-TI"):]
        part = part[:part.find("\n`tbr-bridge")]
        self.assertIn("field-tested", part.splitlines()[0])
        for name in ("docs/avatto-gw90.md", "zrh-gw90-0.5.0-bootloader.bin` (0x1000)", "zrh-safeboot-0.1.0-gw90.bin` (0x10000)",
                     "zrh-gw90-0.5.0-app.bin` (0x200000)", "read-flash 0 ALL gw90-esp32-a.bin", "erase-flash",
                     "write-flash 0x0 zrh-gw90-0.5.0-full.bin"):
            self.assertIn(name, part)
        # Not in the S3 table, not with the HMG-01 Plus's shared parts, none of those in its part.
        self.assertNotIn("zrh-gw90", text[:text.index("## HamGeek HMG-01 Plus")])
        self.assertNotIn("zrh-gw90", text[text.index("## HamGeek HMG-01 Plus"):text.index("## AVATTO GW90-TI")])
        self.assertNotIn("-lite.bin", part)

    def test_the_pr2_gets_its_own_part_with_both_backups(self):
        pr2 = {"id": "sonoff-zbbridge-pr2", "firmware": "zrh-pr2", "web_install": True, "usb_erase": True,
               "radio": "the zigbee-rs NCP for its 2 MB H2", "files": {
                   "full": entry("zrh-pr2-0.6.0-full.bin", 0), "app": entry("zrh-pr2-0.6.0-app.bin", 0x200000),
                   "bootloader": entry("zrh-pr2-0.6.0-bootloader.bin", 0),
                   "partition_table": entry("zrh-pr2-0.6.0-partitions.bin", 0x8000),
                   "otadata": entry("zrh-pr2-0.6.0-otadata.bin", 0xE000),
                   "safeboot": entry("zrh-safeboot-0.1.1-pr2.bin", 0x10000)}}
        text = release_notes.notes({**MANIFEST, "boards": MANIFEST["boards"] + [pr2]}, CHANGELOG, require=True)
        part = text[text.index("## SONOFF ZBBridge-PR2"):]
        part = part[:part.find("\n`tbr-bridge")]
        for name in ("docs/sonoff-zbbridge-pr2.md", "zrh-pr2-0.6.0-bootloader.bin` (0x0)", "zrh-safeboot-0.1.1-pr2.bin` (0x10000)",
                     "zrh-pr2-0.6.0-app.bin` (0x200000)", "--chip esp32s3", "read-flash 0 ALL pr2-s3-a.bin", "erase-flash",
                     "write-flash 0x0 zrh-pr2-0.6.0-full.bin", "back up the H2 too"):
            self.assertIn(name, part)
        self.assertNotIn("zrh-pr2", text[:text.index("## SONOFF ZBBridge-PR2")])

    def test_zrh_pr2_matter_gets_its_own_part_as_an_experimental_channel(self):
        matter = {"id": "sonoff-zbbridge-pr2-matter", "firmware": "zrh-pr2-matter", "edition": "matter",
                  "web_install": True, "usb_erase": True, "files": {
                      "full": entry("zrh-pr2-matter-0.6.0-full.bin", 0),
                      "app": entry("zrh-pr2-matter-0.6.0-app.bin", 0x200000)}}
        text = release_notes.notes({**MANIFEST, "boards": MANIFEST["boards"] + [matter]}, CHANGELOG, require=True)
        part = text[text.index("## SONOFF ZBBridge-PR2 with the Matter bridge"):]
        part = part[:part.find("\n`tbr-bridge")]
        self.assertIn("(experimental, opt-in)", part.splitlines()[0])
        for want in ("docs/matter-bridge.md", "test certificates", "test-net DCL", "Google Home Developer Console",
                     "Its own update channel", "zrh-pr2-matter-0.6.0-app.bin", "zrh-pr2-matter-0.6.0-full.bin",
                     "Settings › Apps › Matter Server › Configuration", "*Last good*",
                     "previous channel's last good release"):
            self.assertIn(want, part)
        self.assertNotIn("zrh-pr2-matter", text[:text.index("## SONOFF ZBBridge-PR2 with the Matter bridge")])

    def test_a_development_build_says_it_is_unsigned_before_its_changelog(self):
        text = release_notes.notes({**MANIFEST, "signature": "unsigned", "channel": "dev"}, CHANGELOG, require=True)
        self.assertIn("**Development build, unsigned:**", text)
        self.assertLess(text.index("Development build, unsigned"), text.index("Crash fix."))
        self.assertNotIn("unsigned", release_notes.notes(MANIFEST, CHANGELOG, require=True))

    def test_a_signed_release_names_its_keys(self):
        text = release_notes.notes({**MANIFEST, "trust": {"release_keys": ["0123456789abcdef"]}}, CHANGELOG, require=True)
        self.assertIn("**Signed:**", text)
        self.assertIn("`0123456789abcdef`", text)
        two = release_notes.notes({**MANIFEST, "trust": {"release_keys": ["0123456789abcdef", "fedcba9876543210"]}},
                                  CHANGELOG, require=True)
        self.assertIn("`0123456789abcdef` (current), `fedcba9876543210` (next)", two)
        self.assertNotIn("**Signed:**", release_notes.notes({**MANIFEST, "signature": "unsigned",
                                                              "trust": {"release_keys": ["0123456789abcdef"]}}, CHANGELOG, require=True))


if __name__ == "__main__":
    unittest.main()
