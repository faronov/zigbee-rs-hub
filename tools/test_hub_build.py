import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import tomllib
import unittest


ROOT = Path(__file__).resolve().parent.parent
_spec = importlib.util.spec_from_file_location("release_images", ROOT / "tools/release-images.py")
release_images = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(release_images)


def marked_features(selected: str, manifest: Path = ROOT / "firmware/hub/Cargo.toml") -> list[str]:
    """The features firmware/hub/build.rs marks in an image built with
    `--features selected`: those and the tbr-hub features they imply,
    without `default`, `app`, `zrhp`, `remote-radio` and `catalog-full` (not
    marked)."""
    table = tomllib.loads(manifest.read_text())["features"]
    out, todo = set(), selected.split(",")
    while todo:
        f = todo.pop()
        # `dep:x` and `crate/feature` entries are not features of tbr-hub.
        if f in table and f not in out:
            out.add(f)
            todo.extend(table[f])
    return sorted(out - {"default", "app", "zrhp", "remote-radio", "catalog-full"})


class HubBuildTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        (self.root / "tools").mkdir()
        (self.root / "firmware/hub").mkdir(parents=True)
        (self.root / "firmware/safeboot").mkdir(parents=True)
        self.script = self.root / "tools/build-hub-firmware.sh"
        shutil.copyfile(ROOT / "tools/build-hub-firmware.sh", self.script)
        bindir = self.root / "bin"
        bindir.mkdir()
        cargo = bindir / "cargo"
        cargo.write_text("""#!/usr/bin/env python3
import json, os, pathlib, sys
with open(os.environ["CALL_LOG"], "a") as out:
    out.write(json.dumps({"args": sys.argv[1:], "target": os.environ["CARGO_TARGET_DIR"],
                          "sdkconfig": os.environ.get("ESP_IDF_SDKCONFIG_DEFAULTS"),
                          "mcu": os.environ.get("MCU")}) + "\\n")
name = "zrh-safeboot" if pathlib.Path.cwd().name == "safeboot" else "tbr-hub"
triple = sys.argv[sys.argv.index("--target") + 1] if "--target" in sys.argv else "xtensa-esp32s3-espidf"
elf = pathlib.Path(os.environ["CARGO_TARGET_DIR"]) / triple / "release" / name
elf.parent.mkdir(parents=True, exist_ok=True)
elf.write_text(" ".join(sys.argv[1:]))
""")
        cargo.chmod(0o755)
        self.log = self.root / "calls.jsonl"
        self.env = {
            **os.environ,
            "PATH": str(bindir) + os.pathsep + os.environ["PATH"],
            "CALL_LOG": str(self.log),
        }

    def run_build(self, *args):
        result = subprocess.run(
            ["bash", str(self.script), *args], env=self.env, capture_output=True, text=True
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        return [json.loads(line) for line in self.log.read_text().splitlines()]

    @staticmethod
    def features(call):
        args = call["args"]
        return args[args.index("--features") + 1] if "--features" in args else ""

    @staticmethod
    def coredump(call):
        """The core dump writer the build's sdkconfig gives (the marker's `coredump=`)."""
        return "none" if (call["sdkconfig"] or "").endswith("firmware/hub/sdkconfig.4mb") else "flash"

    @staticmethod
    def hub(calls):
        """The tbr-hub builds (the last call of a full build is the updater's)."""
        return [c for c in calls if Path(c["target"]).name != "target-safeboot"]

    def test_every_script_built_image_is_what_the_script_builds(self):
        """boards/generated/images.json (RFC 0001): each image built by this script (`build.script`) comes out of
        `--layout <script> --psram <its PSRAM>` with its features, default features and sdkconfig list (the crate's
        own when the script sets none), in its target dir; every image's updater `--layout` builds into the updater's."""
        images = json.loads((ROOT / "boards/generated/images.json").read_text())["images"]
        crate_sdk = lambda crate: ";".join(tomllib.loads((ROOT / crate / "Cargo.toml").read_text())
                                           ["package"]["metadata"]["esp-idf-sys"]["esp_idf_sdkconfig_defaults"])
        (self.root / "firmware/hub/Cargo.toml").write_text("[features]\ndev = []\n")
        scripted = [i for i in images if i["script"]]
        self.assertTrue(scripted)
        for i in scripted:
            with self.subTest(image=i["id"]):
                for old in self.root.glob("target*"):
                    shutil.rmtree(old)
                self.log.unlink(missing_ok=True)
                calls = self.run_build("--layout", i["script"], "--psram", i["psram"] or "quad", "--locked")
                elf = self.root / i["target_dir"] / i["rust_target"] / "release" / i["package"]
                self.assertTrue(elf.is_file(), f"{elf} not built")
                args = elf.read_text().split()
                self.assertEqual(self.features({"args": args}), ",".join(i["cargo_features"]))
                self.assertEqual("--no-default-features" in args, not i["default_features"])
                call = next(c for c in calls if c["args"] == args)
                self.assertEqual(call["sdkconfig"] or crate_sdk(i["crate"]), ";".join(i["sdkconfig"]))
        # Every image's updater (script-built or not): its --layout builds it, for the image's chip, into its dir.
        for i in [i for i in images if i["updater"]]:
            u = i["updater"]
            with self.subTest(image=i["id"], updater=u["build"]):
                for old in self.root.glob("target*"):
                    shutil.rmtree(old)
                self.log.unlink(missing_ok=True)
                self.run_build("--layout", u["build"], "--locked")
                sb = self.root / u["target_dir"] / i["rust_target"] / "release/zrh-safeboot"
                self.assertTrue(sb.is_file(), f"{sb} not built")
                self.assertEqual(self.features({"args": sb.read_text().split()}), ",".join(u["features"]))

    def test_four_mb_builds_only_basic_quad_and_octal(self):
        calls = self.run_build("--layout", "4mb", "--locked", "--offline")
        self.assertEqual([self.features(c) for c in calls], ["zrhp,app,mqtt-lite,log-warn,ota", "zrhp,app,mqtt-lite,log-warn,ota"])
        self.assertTrue(all("--no-default-features" in c["args"] for c in calls), "no remote radio on 4 MB")
        self.assertEqual([Path(c["target"]).name for c in calls], ["target", "target-opi"])
        # The 4 MB table has no `coredump` partition: sdkconfig.4mb last (no writer).
        self.assertEqual(calls[0]["sdkconfig"], "firmware/bridge/sdkconfig.defaults;firmware/hub/sdkconfig.defaults;firmware/hub/sdkconfig.4mb")
        self.assertEqual(calls[1]["sdkconfig"], "firmware/bridge/sdkconfig.defaults;firmware/hub/sdkconfig.defaults;"
                         "firmware/hub/sdkconfig.octal;firmware/hub/sdkconfig.4mb")
        self.assertTrue(all(c["args"][-2:] == ["--locked", "--offline"] for c in calls))
        self.assertFalse((self.root / "target-8mb").exists())

    def test_default_build_keeps_advanced_eight_mb_artifacts_separate(self):
        calls = self.run_build("--locked")
        self.assertEqual(
            [self.features(c) for c in calls],
            ["mqtt,advanced,ota-store,json-migration,catalog-fetch", "zrhp,app,mqtt-lite,log-warn,ota", "mqtt,advanced,ota-store,json-migration,catalog-fetch", "zrhp,app,mqtt-lite,log-warn,ota", ""],
        )
        # The 8 MB images with the hub's sdkconfig (the core dump writer), the 4 MB ones with sdkconfig.4mb.
        self.assertEqual([self.coredump(c) for c in calls[:-1]], ["flash", "none", "flash", "none"])
        self.assertIsNone(calls[0]["sdkconfig"])
        self.assertTrue(calls[2]["sdkconfig"].endswith("firmware/hub/sdkconfig.octal"))
        # The updater last, once, with its own sdkconfig and target dir.
        self.assertEqual(Path(calls[-1]["target"]).name, "target-safeboot")
        self.assertIsNone(calls[-1]["sdkconfig"])
        self.assertTrue((self.root / "target-safeboot/xtensa-esp32s3-espidf/release/zrh-safeboot").is_file())
        for folder in ["target-8mb", "target-8mb-opi"]:
            elf = self.root / folder / "xtensa-esp32s3-espidf/release/tbr-hub"
            self.assertIn("mqtt,advanced,ota-store,json-migration,catalog-fetch", elf.read_text())

    def test_release_board_features_are_what_the_build_selects(self):
        # release-images.py checks each image's marker against its board
        # entry: the entries must name the features this script builds
        # (with this tree's tbr-hub features: the developer edition once it
        # has `dev`).
        shutil.copyfile(ROOT / "firmware/hub/Cargo.toml", self.root / "firmware/hub/Cargo.toml")
        calls = self.hub(self.run_build("--psram", "quad"))
        stashes = ["target-8mb"] + (["target-8mb-devtools"] if len(calls) == 3 else []) + ["target"]
        self.assertEqual(len(calls), len(stashes))
        built = {d: marked_features(self.features(c)) for d, c in zip(stashes, calls)}
        writer = {d: self.coredump(c) for d, c in zip(stashes, calls)}
        boards = release_images.s3_boards()
        self.assertEqual({b["target"].removesuffix("-opi") for b in boards}, set(stashes))
        for spec in boards:
            with self.subTest(board=spec["id"]):
                d = spec["target"].removesuffix("-opi")
                release_images.check_build(spec, built[d], spec["psram"], writer[d])
        # Zigbee device OTA in every S3 image (its store, the catalog's own
        # download and the 0.4.x JSON reader in the 8 MB images only).
        self.assertEqual(built["target-8mb"], ["advanced", "catalog-fetch", "json-migration", "mqtt", "ota", "ota-store"])
        self.assertEqual(built["target"], ["log-warn", "mqtt", "mqtt-lite", "ota"])

    def test_developer_edition_once_tbr_hub_has_dev(self):
        manifest = self.root / "firmware/hub/Cargo.toml"
        manifest.write_text('[features]\nadvanced = []\nmqtt = []\nota = []\nota-store = ["ota"]\n'
                            'json-migration = ["app"]\ncatalog-fetch = ["app"]\ndev = ["advanced", "hub-web/dev"]\n')
        calls = self.hub(self.run_build("--locked"))
        self.assertEqual([self.features(c) for c in calls], ["mqtt,advanced,ota-store,json-migration,catalog-fetch", "mqtt,dev,ota-store,json-migration,catalog-fetch", "zrhp,app,mqtt-lite,log-warn,ota"] * 2)
        for folder in ["target-8mb-devtools", "target-8mb-devtools-opi"]:
            elf = self.root / folder / "xtensa-esp32s3-espidf/release/tbr-hub"
            self.assertIn("mqtt,dev,ota-store,json-migration,catalog-fetch", elf.read_text())
        # The 4 MB build stays last: target[-opi] holds the 4 MB ELF.
        self.assertEqual((self.root / "target/xtensa-esp32s3-espidf/release/tbr-hub").read_text().split()[-2:],
                         ["zrhp,app,mqtt-lite,log-warn,ota", "--locked"])
        spec = next(b for b in release_images.BOARDS if b["id"] == "thread-br-s3-hub-8mb-devtools")
        release_images.check_build(spec, marked_features("mqtt,dev,ota-store,json-migration,catalog-fetch", manifest), "quad", "flash")
        self.log.unlink()
        calls = self.run_build("--layout", "devtools", "--psram", "octal")
        self.assertEqual([(self.features(c), Path(c["target"]).name) for c in calls], [("mqtt,dev,ota-store,json-migration,catalog-fetch", "target-opi")])

    def test_safeboot_layout_builds_the_updater_only(self):
        calls = self.run_build("--layout", "safeboot", "--locked")
        self.assertEqual(len(calls), 1)
        self.assertEqual((Path(calls[0]["target"]).name, calls[0]["args"]), ("target-safeboot", ["build", "--release", "--locked"]))

    def test_safeboot_lite_layout_builds_the_classic_esp32_updater_only(self):
        calls = self.run_build("--layout", "safeboot-lite")
        self.assertEqual(len(calls), 1)
        c = calls[0]
        self.assertEqual((Path(c["target"]).name, c["args"], c["mcu"], c["sdkconfig"]),
                         ("target-safeboot", ["build", "--release", "--target", "xtensa-esp32-espidf"], "esp32", None))

    def test_safeboot_board_layouts_build_their_updater_and_keep_its_elf(self):
        for board in ("gw90", "gw03"):
            with self.subTest(board=board):
                if self.log.exists():
                    self.log.unlink()
                calls = self.run_build("--layout", f"safeboot-{board}", "--locked")
                self.assertEqual(len(calls), 1)
                c = calls[0]
                self.assertEqual((Path(c["target"]).name, c["mcu"], c["sdkconfig"], self.features(c)),
                                 ("target-safeboot", "esp32", None, f"board-{board}"))
                kept = self.root / f"target-safeboot-{board}/xtensa-esp32-espidf/release/zrh-safeboot"
                self.assertIn(f"board-{board}", kept.read_text())

    def test_pr2_layout_builds_zrh_pr2_alone_with_its_sdkconfig(self):
        calls = self.run_build("--layout", "pr2", "--locked")
        self.assertEqual(len(calls), 1)
        c = calls[0]
        self.assertEqual(Path(c["target"]).name, "target-pr2")
        self.assertEqual(c["sdkconfig"], "firmware/bridge/sdkconfig.defaults;firmware/hub/sdkconfig.defaults;"
                         "firmware/hub/sdkconfig.octal;firmware/hub/sdkconfig.pr2")
        self.assertNotIn("--no-default-features", c["args"])
        # The marked features are the release entry's (release-images.py checks them in the image).
        shutil.copyfile(ROOT / "firmware/hub/Cargo.toml", self.root / "firmware/hub/Cargo.toml")
        built = marked_features(self.features(c), self.root / "firmware/hub/Cargo.toml")
        self.assertEqual(built, sorted(release_images.PR2["features"]))
        release_images.check_build(release_images.PR2, built, "octal", "none")
        self.assertFalse((self.root / "target-8mb").exists())
        self.log.unlink()
        result = subprocess.run(["bash", str(self.script), "--layout", "pr2", "--psram", "quad"], env=self.env,
                                capture_output=True, text=True)
        self.assertEqual(result.returncode, 2)
        self.assertIn("octal PSRAM", result.stderr)

    def test_safeboot_pr2_layout_builds_its_updater_in_its_own_target_dir(self):
        calls = self.run_build("--layout", "safeboot-pr2", "--locked")
        self.assertEqual(len(calls), 1)
        c = calls[0]
        self.assertEqual((Path(c["target"]).name, c["mcu"], c["sdkconfig"], self.features(c)),
                         ("target-safeboot-pr2", None, None, "board-pr2"))
        self.assertFalse((self.root / "target-safeboot").exists(), "the Thread BR board's updater stays apart")

    def test_devtools_layout_needs_the_feature(self):
        result = subprocess.run(["bash", str(self.script), "--layout", "devtools"], env=self.env,
                                capture_output=True, text=True)
        self.assertEqual(result.returncode, 2)
        self.assertIn("no feature dev", result.stderr)
        self.assertFalse(self.log.exists())

    def test_one_psram_mode_and_extra_features_reach_cargo(self):
        calls = self.run_build("--layout", "4mb", "--psram", "octal", "--", "--features", "advanced")
        self.assertEqual(len(calls), 1)
        self.assertEqual(self.features(calls[0]), "zrhp,app,mqtt-lite,log-warn,ota")
        self.assertEqual(calls[0]["args"][-2:], ["--features", "advanced"])
        self.assertTrue(calls[0]["sdkconfig"].endswith("sdkconfig.octal;firmware/hub/sdkconfig.4mb"))

    def test_selection_after_cargo_args_is_still_a_selection(self):
        calls = self.run_build("--locked", "--layout", "4mb", "--psram", "quad")
        self.assertEqual([self.features(c) for c in calls], ["zrhp,app,mqtt-lite,log-warn,ota"])
        self.assertEqual(calls[0]["args"][-1], "--locked")
        self.assertNotIn("--layout", calls[0]["args"])

    def test_invalid_selection_fails_before_building(self):
        for args in [("--layout", "16mb"), ("--psram", "4"), ("--layout",)]:
            with self.subTest(args=args):
                result = subprocess.run(
                    ["bash", str(self.script), *args], env=self.env, capture_output=True, text=True
                )
                self.assertEqual(result.returncode, 2)
                self.assertIn("error:", result.stderr)
                self.assertFalse(self.log.exists())


if __name__ == "__main__":
    unittest.main()
