import datetime
import importlib.util
import io
import json
from pathlib import Path
import tempfile
import unittest
import zipfile

TOOLS = Path(__file__).resolve().parent


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


passport = load("passport", TOOLS / "passport.py")
gates = load("release_gates", TOOLS / "release-gates.py")
skew_report = load("skew_report", TOOLS / "zrhp-skew/report.py")
build_ncps = load("build_ncps", TOOLS / "zrhp-skew/build-ncps.py")
fuzz_status = load("fuzz_status", TOOLS.parent / "fuzz/status.py")


def board(id, firmware="tbr-hub", features=(), files=("app",), **extra):
    return {"id": id, "title": id, "firmware": firmware, "layout": "safeboot-4mb", "flash_size": "4MB",
            "features": list(features), "files": {f: {} for f in files}, **extra}


def manifest(*boards, signature=None, version="9.9.9"):
    m = {"product": "zigbee-rs-hub", "tag": f"hub-v{version}", "version": version, "commit": "c" * 40,
         "boards": list(boards)}
    if signature:
        m["signature"] = signature
    return m


class Passport(unittest.TestCase):
    def setUp(self):
        self.evidence = passport.load_evidence()

    def make(self, m, key=False):
        return passport.passport(passport.boards_from_manifest(m), self.evidence,
                                 meta=passport.release_meta(m), key=key, gates=None)

    def test_the_tree_and_its_docs_page_agree(self):
        text = passport.docs_text()
        self.assertEqual((TOOLS.parent / "docs/compatibility.md").read_text(), text,
                         "run tools/passport.py --docs docs/compatibility.md")

    def test_a_board_without_evidence_fails(self):
        with self.assertRaisesRegex(passport.PassportError, "no entry"):
            self.make(manifest(board("thread-br-s3-hub-16mb")))

    def test_backends_must_be_the_ones_the_image_is_built_for(self):
        # The lite ZRHP image's evidence lists ZRHP only.
        with self.assertRaisesRegex(passport.PassportError, "built for"):
            self.make(manifest(board("hmg01-plus", "zrh-lite", ["lite", "znp"])))

    def test_updater_trust_follows_the_layout_and_the_key(self):
        p = self.make(manifest(
            board("thread-br-s3-hub-4mb", files=("app", "safeboot"), safeboot_version="zrh-safeboot-0.2.0"),
            board("sonoff-dongle-max", "zrh-donglem", ["ezsp", "zrhp"], web_install=False),
            board("hmg01-plus-znp", "zrh-lite-znp", ["lite", "znp"]),
            signature="unsigned", version="0.5.0"))
        s3, dongle, lite = p["images"]
        self.assertEqual(p["release_signature"], "unsigned")
        self.assertEqual((s3["updater"]["kind"], s3["updater"]["release_key"]), ("safeboot", False))
        self.assertIn("unchecked", s3["updater"]["trust"])
        self.assertFalse(s3["updater"]["field_updated"])
        self.assertIn("never updated in the field", s3["updater"]["installed"])
        self.assertEqual(dongle["updater"]["kind"], "app")
        self.assertEqual([b["backend"] for b in dongle["backends"]], ["zrhp", "ezsp"])
        self.assertFalse(next(r for r in dongle["recovery"] if r["path"] == "online")["available"])
        # 0.5.0's interim lite table: no updater, USB only.
        self.assertEqual(lite["updater"]["kind"], "none")
        self.assertEqual([r["path"] for r in lite["recovery"] if r["available"]], ["USB"])
        keyed = self.make(manifest(board("thread-br-s3-hub-4mb", files=("safeboot",)),
                                   board("sonoff-dongle-max", "zrh-donglem", ["ezsp", "zrhp"], web_install=False)),
                          key=True)
        self.assertIn("verifies", keyed["images"][0]["updater"]["trust"])
        # Hubs after 0.7.1 install the updater themselves (docs/safeboot.md, "Updating the updater").
        later = self.make(manifest(board("thread-br-s3-hub-4mb", files=("safeboot",)), version="0.7.2"), key=True)
        self.assertTrue(later["images"][0]["updater"]["field_updated"])
        self.assertIn("installs the updater of a signed release", later["images"][0]["updater"]["installed"])
        self.assertFalse(self.make(manifest(board("thread-br-s3-hub-4mb", files=("safeboot",)), version="0.7.1"),
                                   key=True)["images"][0]["updater"]["field_updated"])
        # The Dongle Max's hub checks release statements itself once the image has the keys.
        self.assertFalse(dongle["updater"]["release_key"])
        self.assertTrue(keyed["images"][1]["updater"]["release_key"])
        self.assertIn("signed release statement", keyed["images"][1]["updater"]["trust"])
        self.assertIn("checks release statements", passport.render(keyed))
        self.assertEqual(self.make(manifest(board("thread-br-s3-hub-4mb")))["release_signature"], "signed")

    def test_evidence_level_and_its_release_are_rendered(self):
        p = self.make(manifest(board("hmg01-plus-znp", "zrh-lite-znp", ["lite", "znp"])))
        text = passport.render(p)
        self.assertIn("field-reported (0.5.0)", text)
        self.assertIn("hub-v9.9.9", text)

    def test_a_known_failure_follows_the_release(self):
        dongle = board("sonoff-dongle-max", "zrh-donglem", ["ezsp", "zrhp"], web_install=False)
        # As the evidence was before the fix's release was recorded.
        for entry in self.evidence["boards"]:
            if "sonoff-dongle-max" in entry["boards"]:
                entry["backends"]["ezsp"]["known_issue"]["fixed_in"] = None
        # The release it affects says so.
        p = self.make(manifest(dongle, version="0.5.0"))
        ezsp = next(b for b in p["images"][0]["backends"] if b["backend"] == "ezsp")
        self.assertTrue(ezsp["known_issue"]["this_release"])
        self.assertIn("broken in this release", passport.render(p))
        # A later release without a recorded answer fails until the evidence says affected or fixed.
        with self.assertRaisesRegex(passport.PassportError, "record whether 9.9.9 has it"):
            self.make(manifest(dongle))
        for entry in self.evidence["boards"]:
            if "sonoff-dongle-max" in entry["boards"]:
                entry["backends"]["ezsp"]["known_issue"]["fixed_in"] = "9.9.9"
        p = self.make(manifest(dongle))
        ezsp = next(b for b in p["images"][0]["backends"] if b["backend"] == "ezsp")
        self.assertFalse(ezsp["known_issue"]["this_release"])
        self.assertIn("broken in 0.5.0, fixed in 9.9.9", passport.render(p))
        # Between the affected release and the fix: not known, it fails.
        with self.assertRaisesRegex(passport.PassportError, "record whether 0.5.1 has it"):
            self.make(manifest(dongle, version="0.5.1"))
        # Before the affected release, or a release candidate of the fix's release: before the fix.
        for version, broken in (("0.4.4", False), ("9.9.9-rc.1", None), ("10.0.0", False)):
            if broken is None:
                with self.assertRaises(passport.PassportError):
                    self.make(manifest(dongle, version=version))
                continue
            p = self.make(manifest(dongle, version=version))
            ezsp = next(b for b in p["images"][0]["backends"] if b["backend"] == "ezsp")
            self.assertIs(ezsp["known_issue"]["this_release"], broken, version)

    def test_unreleased_boards_are_in_the_docs_only(self):
        text = passport.docs_text()
        self.assertIn("`slzb-06` (no release)", text)
        self.assertIn("broken in 0.5.0 (by analysis)", text)
        with self.assertRaisesRegex(passport.PassportError, "no entry"):
            self.make(manifest(board("slzb-06-other", "zrh-slzb06", ["zrhp", "ezsp"])))

    def test_evidence_levels_need_a_release_and_a_source(self):
        bad = json.loads(passport.EVIDENCE.read_text())
        bad["boards"][0]["backends"]["zrhp"].pop("as_of")
        bad["boards"][0]["backends"]["zrhp"]["level"] = "hil-qualified"
        with tempfile.TemporaryDirectory() as d:
            path = Path(d, "e.json")
            path.write_text(json.dumps(bad))
            with self.assertRaisesRegex(passport.PassportError, "needs as_of"):
                passport.load_evidence(path)
            bad["boards"][0]["backends"]["zrhp"]["as_of"] = "0.5.0"
            bad["boards"][0]["backends"]["zrhp"]["source"] = "docs/nowhere.md"
            path.write_text(json.dumps(bad))
            with self.assertRaisesRegex(passport.PassportError, "does not exist"):
                passport.load_evidence(path)


def fake_api(responses):
    def api(path, raw=False):
        for prefix, value in responses.items():
            if path.startswith(prefix):
                if isinstance(value, Exception):
                    raise value
                return value
        raise gates.GateError(f"unexpected {path}")
    return api


def zipped(status):
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w") as z:
        z.writestr("fuzz-status.json", json.dumps(status))
    return buf.getvalue()


NOW = datetime.datetime(2026, 12, 4, tzinfo=datetime.timezone.utc)
RUN = {"id": 7, "event": "schedule", "created_at": "2026-12-03T02:17:00Z", "html_url": "u", "head_sha": "s"}


class BoardsFromSource(unittest.TestCase):
    """passport.boards_from_source: the registry's images (RFC 0001), in the release manifest's order."""

    def test_every_image_in_the_release_order_with_its_registry_values(self):
        ri = passport.release_images()
        images = {i["id"]: i for i in ri.load_images()}
        boards = passport.boards_from_source()
        ids = [b["id"] for b in boards]
        # The manifest's order: the S3 images in BOARDS' order first, then by RELEASE_ORDER.
        self.assertEqual(ids[:len(ri.s3_boards())], [b["id"] for b in ri.s3_boards()])
        self.assertEqual([passport.RELEASE_ORDER.index(images[i]["board"]) for i in ids],
                         sorted(passport.RELEASE_ORDER.index(images[i]["board"]) for i in ids))
        self.assertEqual(ids[-2:], [ri.PR2["id"], ri.PR2_MATTER["id"]])
        for b in boards:
            i = images[b["id"]]
            self.assertEqual((b["layout"], b["flash_size"], b["psram"], b["web_install"], b["usb_erase"]),
                             (i["layout"], i["flash"]["size"], i["psram"], i["web_install"], i["usb_erase"]))
            self.assertEqual(b["updater"], "safeboot" if i["updater"] else "app")
        # Every image but a developer edition whose crate lacks its feature.
        skipped = {i for i, x in images.items() if x["requires_feature"]
                   and not ri.has_feature(f"{x['crate']}/Cargo.toml", x["requires_feature"])}
        self.assertEqual(set(ids), set(images) - skipped)


class ReleaseGates(unittest.TestCase):
    def fuzz(self, status=None, runs=(RUN,), artifacts=None):
        responses = {"repos/r/actions/workflows/": {"workflow_runs": list(runs)}}
        if artifacts is None:
            artifacts = [{"name": "fuzz-status", "id": 9}] if status is not None else []
        responses["repos/r/actions/runs/7/artifacts"] = {"artifacts": artifacts}
        if status is not None:
            responses["repos/r/actions/artifacts/9/zip"] = zipped(status)
        return gates.fuzz_gate("r", NOW, api=fake_api(responses))

    def test_a_skipped_fuzz_run_is_not_clean(self):
        g = self.fuzz({"overall": "did not run", "counts": {"did not run": 17}})
        self.assertEqual((g["state"], g["ok"]), ("did not run", False))

    def test_a_run_without_its_status_is_unknown(self):
        g = self.fuzz(artifacts=[])
        self.assertEqual((g["state"], g["ok"]), ("unknown", False))

    def test_clean_crashed_and_stale(self):
        self.assertTrue(self.fuzz({"overall": "clean", "counts": {"clean": 17}})["ok"])
        self.assertEqual(self.fuzz({"overall": "crashed", "counts": {"crash": 1}})["state"], "crashed")
        old = {**RUN, "created_at": "2026-11-01T02:17:00Z"}
        g = self.fuzz({"overall": "clean", "counts": {"clean": 17}}, runs=(old,))
        self.assertEqual((g["state"], g["ok"]), ("clean, stale", False))
        # Pull-request runs are not nightlies.
        g = self.fuzz(runs=({**RUN, "event": "pull_request"},))
        self.assertEqual(g["state"], "did not run")

    def test_skew_check_states(self):
        def skew(runs):
            return gates.skew_gate("r", "c" * 40, api=fake_api({"repos/r/commits/": {"check_runs": runs}}))
        self.assertEqual(skew([])["state"], "did not run")
        done = {"status": "completed", "conclusion": "success", "started_at": "1"}
        self.assertEqual((skew([done])["state"], skew([done])["ok"]), ("passed", True))
        self.assertEqual(skew([{**done, "conclusion": "failure"}])["state"], "failed")
        self.assertEqual(skew([{**done, "status": "in_progress"}])["state"], "not finished")


class SkewTools(unittest.TestCase):
    def test_a_scenario_that_did_not_run_is_not_a_pass(self):
        report = {"scenarios": ["a", "b"], "ncps": [{"label": "master", "rev": "f" * 40, "scenarios": [
            {"scenario": "a", "result": "pass"}, {"scenario": "b", "result": "not run"}]}]}
        self.assertEqual(skew_report.summary(report)[0]["verdict"], "incomplete")
        self.assertIn("⚠️ not run", skew_report.render(report))
        self.assertIn("did not run", skew_report.render({"ncps": []}))

    def test_pins_are_full_shas_and_tags_must_not_move(self):
        with tempfile.TemporaryDirectory() as d:
            path = Path(d, "pins.json")
            path.write_text(json.dumps({"schema": 1, "repository": "x", "pins": [
                {"label": "a", "ref": "ncp-v1", "rev": "abc", "role": "previous release"}]}))
            with self.assertRaisesRegex(build_ncps.BuildError, "full commit SHA"):
                build_ncps.load_pins(path)
        pin = {"label": "a", "ref": "ncp-v1", "rev": "1" * 40, "repository": "x"}
        moved = f"{'2' * 40}\trefs/tags/ncp-v1^{{}}\n"
        run = build_ncps.run
        try:
            build_ncps.run = lambda *a, **k: moved
            with self.assertRaisesRegex(build_ncps.BuildError, "pinned"):
                build_ncps.check_ref(pin)
            build_ncps.run = lambda *a, **k: f"{'2' * 40}\trefs/heads/ncp-v1\n"
            self.assertIn("now", build_ncps.check_ref(pin))
        finally:
            build_ncps.run = run


class SkewStamps(unittest.TestCase):
    def test_stamps_of_dotted_labels_do_not_collide(self):
        with tempfile.TemporaryDirectory() as d:
            cache = Path(d)
            rev = "6" * 40
            for label in ("ncp-v0.1.7", "ncp-v0.1.8"):
                out = build_ncps.binary(label, rev, cache)
                out.parent.mkdir(parents=True, exist_ok=True)
                out.write_bytes(b"")
                out.with_name(out.name + ".inputs").write_text(build_ncps.inputs_digest(label, rev, "rustc") + "\n")
            self.assertTrue(build_ncps.up_to_date("ncp-v0.1.7", rev, cache, "rustc"))
            self.assertTrue(build_ncps.up_to_date("ncp-v0.1.8", rev, cache, "rustc"))
            self.assertFalse(build_ncps.up_to_date("ncp-v0.1.8", rev, cache, "other rustc"))


class FuzzStatus(unittest.TestCase):
    def test_overall(self):
        self.assertEqual(fuzz_status.overall([]), "did not run")
        self.assertEqual(fuzz_status.overall(["clean", "did not run"]), "partial")
        self.assertEqual(fuzz_status.overall(["clean", "crash", "did not run"]), "crashed")
        self.assertEqual(fuzz_status.overall(["clean"]), "clean")
        self.assertEqual(fuzz_status.overall(["clean", "not selected"]), "clean")
        self.assertEqual(fuzz_status.overall(["not selected", "not selected"]), "not needed")

    def test_a_pull_request_expects_only_its_selected_targets(self):
        with tempfile.TemporaryDirectory() as d:
            class A:
                job, target, targets, setup, build, run, seconds = "smoke", None, "ws_api", "success", "success", "success", 20
                results = f"{d}/results.txt"
            Path(A.results).write_text("ws_api clean\n")
            smoke = Path(d) / "smoke.json"
            smoke.write_text(json.dumps(fuzz_status.record(A)))
            status = fuzz_status.merge([str(smoke)], ["ws_api"])
            self.assertEqual(status["overall"], "clean")
            self.assertEqual(status["targets"]["zcl_frame"]["state"], "not selected")
            self.assertEqual(status["counts"]["not selected"], len(fuzz_status.targets()) - 1)
            # Without the selection (a nightly) every target is expected.
            self.assertEqual(fuzz_status.merge([str(smoke)])["overall"], "partial")
            self.assertEqual(fuzz_status.merge([], [])["overall"], "not needed")

    def test_a_job_whose_setup_failed_ran_nothing(self):
        class A:
            job, target, setup, build, run, results, seconds = "nightly", "ws_api", "failure", "skipped", "skipped", None, 600
        status = fuzz_status.record(A)
        self.assertEqual(status["targets"]["ws_api"]["state"], "did not run")
        A.setup, A.build, A.run = "success", "success", "success"
        self.assertEqual(fuzz_status.record(A)["targets"]["ws_api"]["state"], "clean")


if __name__ == "__main__":
    unittest.main()
