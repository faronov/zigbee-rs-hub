import importlib.util
from pathlib import Path
import re
import unittest

TOOLS = Path(__file__).resolve().parent
ROOT = TOOLS.parent
spec = importlib.util.spec_from_file_location("ci_changes", TOOLS / "ci-changes.py")
ci_changes = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ci_changes)

IMAGES = set(ci_changes.IMAGES)


def selected(files):
    return {k for k, (on, _) in ci_changes.select_ci(files).items() if on}


def run_main(*argv) -> dict[str, str]:
    import contextlib
    import io
    out = io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(io.StringIO()):
        ci_changes.main(list(argv))
    return dict(line.split("=", 1) for line in out.getvalue().splitlines())


def pr_selected(*files, labels=""):
    """A pull request's jobs (its labels, comma-separated) and whether it runs everything (`full`)."""
    out = run_main("ci", "--event", "pull_request", "--labels", labels, "--files", *files)
    return {k for k, v in out.items() if v == "true" and k != "full"}, out["full"] == "true"


def jobs(workflow: str) -> dict[str, str]:
    """A workflow's jobs: id -> its text, with the scripts its steps run
    (tools/ci/<job>.sh, which hold ci.yml's commands)."""
    text = (ROOT / ".github/workflows" / workflow).read_text().split("\njobs:\n", 1)[1]
    indent = re.search(r"(?m)^( +)[a-z0-9-]+:$", text).group(1)
    parts = re.split(rf"\n(?={indent}[a-z0-9-]+:\n)", "\n" + text)
    out = {}
    for p in parts:
        if p.strip():
            for script in sorted(set(re.findall(r"\btools/ci/[a-z0-9-]+\.sh\b", p))):
                p += "\n" + (ROOT / script).read_text()
            out[p.strip().split(":", 1)[0]] = p
    return out


def example_file(ref: str) -> str | None:
    """A file under a path a workflow names, or under its nearest existing
    parent (a build output's path names its crate; None: no such path)."""
    ref = ref.rstrip("/.")
    while ref.count("/") > 1 and not (ROOT / ref).exists():
        ref = ref.rsplit("/", 1)[0]
    path = ROOT / ref
    if path.is_dir():
        return f"{ref}/src/main.rs" if ref.startswith("firmware/") else f"{ref}/x"
    return ref if path.is_file() else None


class CiSelection(unittest.TestCase):
    def test_docs_only_runs_no_build(self):
        self.assertEqual(selected(["docs/setup.md", "docs/setup.ru.md", "README.md", "CHANGELOG.md",
                                   "docs/images/map.png", "crates/zdef/README.md"]), set())

    def test_a_crate_runs_everything(self):
        self.assertEqual(selected(["CHANGELOG.md", "crates/hub-devices/src/lib.rs"]), {"rust", "s31hub", *IMAGES})

    def test_a_crate_the_s31_does_not_link_leaves_it_out(self):
        self.assertEqual(selected(["crates/hub-mqtt/src/lib.rs"]), {"rust", *IMAGES})

    def test_an_unknown_path_runs_everything_but_the_s31(self):
        self.assertEqual(selected(["boards/boards/new-board.toml"]), {"rust", *IMAGES})
        self.assertEqual(selected(["some/new/dir/file.rs"]), {"rust", *IMAGES})

    def test_host_only_paths(self):
        for f in ("crates/hub-host/src/main.rs", "firmware/linux/Dockerfile", "tools/hubctl/src/main.rs",
                  "api/schema/inventory.json"):
            self.assertEqual(selected([f]), {"rust"}, f)

    def test_a_workspace_members_manifest_builds_everything(self):
        for f in ("tools/hubctl/Cargo.toml", "crates/hub-host/Cargo.toml", "tools/boardc/Cargo.toml",
                  "firmware/linux/Cargo.toml", "Cargo.toml"):
            self.assertEqual(selected([f]), {"rust", *IMAGES} | ({"s31hub"} if f == "Cargo.toml" else set()), f)

    def test_the_board_registry_runs_on_every_pull_request(self):
        # tools/boardc's tests read the workflows, build-hub-firmware.sh, every image's
        # sdkconfig, sources and partition tables: no path rule follows them, so the
        # always-run job runs them, and no gated job does.
        ci = jobs("ci.yml")
        self.assertNotIn("needs.changes", ci["docs"])
        for step in ("cargo test -p hub-boardc", "boardc -- validate", "boardc -- gen --check"):
            self.assertIn(step, ci["docs"])
            self.assertEqual([j for j, t in ci.items() if j != "docs" and step in t], [])
        self.assertEqual(selected(["tools/boardc/src/main.rs", "tools/boardc/tests/images.rs"]), set())

    def test_rust_tests_read_only_paths_that_select_the_rust_jobs(self):
        # Every repository path a host crate's code or tests name (outside its crate)
        # must select the host Rust jobs (tools/boardc runs in the always-run job).
        literal = re.compile(r'"(?:\.\./)*((?:docs|firmware|tools|boards|api|schema|definitions|keys|fuzz|'
                             r'research|\.github)(?:/[^"{}\s]*)?)"')
        files = [*ROOT.glob("crates/**/*.rs"), *ROOT.glob("tools/**/*.rs"), *ROOT.glob("firmware/linux/**/*.rs")]
        checked = 0
        for f in files:
            rel = f.relative_to(ROOT)
            if "target" in rel.parts or rel.parts[:2] == ("tools", "boardc"):
                continue
            for ref in literal.findall(f.read_text(errors="ignore")):
                path = ROOT / ref.rstrip("/")
                while not path.exists() and path != ROOT:
                    path = path.parent
                if path == ROOT:
                    continue
                example = path.relative_to(ROOT).as_posix() + ("/x" if path.is_dir() else "")
                checked += 1
                self.assertIn("rust", ci_changes.ci_keys(example), f"{rel} reads {ref}")
        self.assertGreater(checked, 10)

    def test_one_image_crate_builds_its_image_only(self):
        self.assertEqual(selected(["firmware/donglem/src/main.rs"]), {"donglem"})
        self.assertEqual(selected(["firmware/gw90/sdkconfig.defaults"]), {"gw90", "teth"})
        self.assertEqual(selected(["firmware/teth/src/main.rs", "firmware/teth/sdkconfig.defaults"]), {"teth"})
        self.assertEqual(selected(["firmware/tipoe/src/main.rs"]), {"lite"})
        self.assertEqual(selected(["firmware/lite/sdkconfig.defaults"]), {"lite", "gw03", "gw90", "teth", "zbbp"})
        self.assertEqual(selected(["firmware/lite/src/main.rs"]), {"lite", "gw03"})
        self.assertEqual(selected(["firmware/s3mg21-usj/src/main.rs", "firmware/s3mg21-usj/sdkconfig.defaults"]),
                         {"s3mg21"})
        self.assertEqual(selected(["firmware/s31hub/src/main.rs", "firmware/s31hub/Cargo.toml",
                                   "firmware/s31hub/partitions.csv"]), {"s31hub"})

    def test_shared_firmware_files_build_everything(self):
        # hub-core's tests read the partition tables; a member's manifest is the workspace's.
        self.assertEqual(selected(["firmware/gw90/partitions.csv"]), {"rust", *IMAGES})
        self.assertEqual(selected(["firmware/zbbp/Cargo.toml"]), {"rust", *IMAGES})
        self.assertEqual(selected(["firmware/gateway/src/lib.rs"]), {"rust", *IMAGES})
        self.assertEqual(selected(["firmware/espapp/src/lib.rs"]), {"rust", "s31hub", *IMAGES})

    def test_python_tools_run_in_the_checks_job_only(self):
        self.assertEqual(selected(["tools/test_release_images.py", "tools/api_schema.py", "tools/flow/h2link.py",
                                   "tools/ci-changes.py"]), set())
        # A tool the image jobs run builds them.
        self.assertEqual(selected(["tools/release-images.py"]), {"rust", *IMAGES})

    def test_a_jobs_script_selects_its_job(self):
        # tools/ci/<job>.sh holds what the job's steps run; lib.sh is every job's.
        self.assertEqual(selected(["tools/ci/donglem.sh"]), {"donglem"})
        self.assertEqual(selected(["tools/ci/firmware.sh"]), {"tbr"})
        self.assertEqual(selected(["tools/ci/hub-devices.sh"]), {"rust"})
        self.assertEqual(selected(["tools/ci/s31hub.sh"]), {"s31hub"})
        self.assertEqual(selected(["tools/ci/lib.sh"]), {"rust", "s31hub", *IMAGES})
        self.assertEqual(selected(["tools/ci/docs.sh", "tools/precheck"]), set())

    def test_other_workflows_select_nothing_here(self):
        self.assertEqual(selected([".github/workflows/fuzz.yml", ".github/workflows/hub-release.yml",
                                   "fuzz/fuzz_targets/mdns.rs"]), set())
        self.assertEqual(selected([".github/workflows/ci.yml"]), {"rust", "s31hub", *IMAGES})

    def test_every_images_sdkconfig_inputs_select_its_job(self):
        # Each crate a job builds (`working-directory: firmware/<crate>`) reads the sdkconfig files its
        # Cargo.toml lists (esp_idf_sdkconfig_defaults): a change to any of them must select that job.
        checked = 0
        for job, text in jobs("ci.yml").items():
            gate = re.search(r"if: needs\.changes\.outputs\.([a-z0-9]+) == 'true'", text)
            if not gate:
                continue
            for crate in sorted(set(re.findall(r"(?:working-directory: |\bcd )(firmware/[a-z0-9-]+)", text))):
                manifest = (ROOT / crate / "Cargo.toml").read_text()
                listed = re.search(r"^esp_idf_sdkconfig_defaults = \[(.*)\]$", manifest, re.M)
                if not listed:
                    continue
                for path in re.findall(r'"([^"]+)"', listed.group(1)):
                    # Relative to the workspace root: the repository's, or a crate's own (firmware/s31hub).
                    if not (ROOT / path).is_file():
                        path = f"{crate}/{path}"
                    self.assertTrue((ROOT / path).is_file(), path)
                    checked += 1
                    with self.subTest(job=job, path=path):
                        self.assertIn(gate.group(1), ci_changes.ci_keys(path), f"{job} builds {crate} from {path}")
        self.assertGreater(checked, 20)

    def test_every_job_gate_is_a_key_and_every_path_it_names_selects_it(self):
        gates = {}
        for job, text in jobs("ci.yml").items():
            m = re.search(r"if: needs\.changes\.outputs\.([a-z0-9]+) == 'true'", text)
            if m:
                gates[job] = m.group(1)
                for ref in sorted(set(re.findall(r"\b((?:tools|firmware)/[A-Za-z0-9_./-]+)", text))):
                    f = example_file(ref)
                    if f is not None:
                        self.assertIn(m.group(1), ci_changes.ci_keys(f), f"{job} names {ref}")
        self.assertEqual(set(gates.values()), set(ci_changes.CI_KEYS))
        # Every image job and the host Rust jobs are gated; the checks job always runs.
        self.assertNotIn("docs", gates)
        self.assertEqual(gates["firmware"], "tbr")


class PullRequestImages(unittest.TestCase):
    REPRESENTATIVE = {"tbr", "gw03", "gw90", "mp10"}

    def test_shared_code_builds_the_representative_images(self):
        for f in ("crates/hub-devices/src/lib.rs", "Cargo.lock", "Cargo.toml", "some/new/dir/file.rs"):
            self.assertEqual(pr_selected(f), ({"rust", *self.REPRESENTATIVE}, False), f)

    def test_an_images_own_paths_select_it_exactly(self):
        self.assertEqual(pr_selected("tools/ci/pr2.sh"), ({"pr2"}, False))
        self.assertEqual(pr_selected("firmware/donglem/src/main.rs"), ({"donglem"}, False))
        self.assertEqual(pr_selected("firmware/s31hub/src/main.rs"), ({"s31hub"}, False))
        self.assertEqual(pr_selected("firmware/lite/src/main.rs"), ({"lite", "gw03"}, False))
        # Shared code a job names (its sdkconfig, golden, a tool it runs) adds that job.
        self.assertEqual(pr_selected("firmware/hub/sdkconfig.pr2"), ({"rust", "pr2", *self.REPRESENTATIVE}, False))
        self.assertEqual(pr_selected("tools/golden/release-manifest-pr2.json", "crates/hub-app/src/lib.rs"),
                         ({"rust", "pr2", *self.REPRESENTATIVE}, False))
        self.assertTrue({"donglem", "slzb06"} <= pr_selected("tools/size-report.py")[0])

    def test_the_label_full_ci_and_the_ci_definition_build_everything(self):
        every = {"rust", "s31hub", *IMAGES}
        self.assertEqual(pr_selected("crates/hub-devices/src/lib.rs", labels="bug,full-ci"), (every, True))
        self.assertEqual(pr_selected(".github/workflows/ci.yml"), (every, True))
        self.assertEqual(pr_selected("docs/ci.md", labels="full-ci"), (set(), True))
        # Adding either label starts its workflow at once (a workflow of its own: no `labeled` trigger in theirs).
        labels = (ROOT / ".github/workflows/labels.yml").read_text()
        for label, workflow in ((ci_changes.FULL_LABEL, "ci.yml"), (ci_changes.RELEASE_LABEL, "hub-release.yml")):
            self.assertIn(f"{label}) workflow={workflow} ;;", labels)
            self.assertIn(f"github.event.label.name == '{label}'", labels)
        self.assertEqual(selected([".github/workflows/labels.yml"]), set())

    def test_every_image_job_runs_where_the_changes_job_says(self):
        # Each ESP image job takes its runner from the map the changes job writes (the self-hosted
        # build host or GitHub's), and sets the build host up and saves its build trees there.
        ci = jobs("ci.yml")
        listed = re.search(r"for job in ([a-z0-9 ]+); do", ci["changes"]).group(1).split()
        routed = [j for j, t in ci.items() if "needs.changes.outputs.build-runners" in t]
        self.assertEqual(sorted(listed), sorted(routed))
        for job in routed:
            text = ci[job]
            self.assertIn(f"fromJSON(needs.changes.outputs.build-runners).{job} }}}}", text)
            self.assertEqual(re.findall(r"job: ([a-z0-9]+)\n", text), [job, job], job)
            self.assertIn("clean: false", text)
        gate = {re.search(r"outputs\.([a-z0-9]+) == 'true'", ci[j]).group(1) for j in routed}
        self.assertEqual(gate, {*IMAGES, ci_changes.S31})

    def test_other_events_build_everything(self):
        for event in ("push", "schedule", "workflow_dispatch"):
            out = run_main("ci", "--event", event)
            self.assertEqual({k for k, v in out.items() if v == "true"}, {*ci_changes.CI_KEYS, "full"}, event)

    def test_the_representative_images_and_linux_cross_match_ci_yml(self):
        self.assertEqual(set(ci_changes.REPRESENTATIVE), self.REPRESENTATIVE)
        cross = jobs("ci.yml")["linux-cross"]
        arches = re.search(r"^\s+arch: \[(.*)\]$", cross, re.M).group(1).split(", ")
        excluded = re.findall(r'\{"arch":"([a-z0-9]+)"\}', cross)
        self.assertEqual([a for a in arches if a not in excluded], list(ci_changes.PR_LINUX_CROSS))
        self.assertIn("needs.changes.outputs.full == 'true'", cross)


class ReleaseSelection(unittest.TestCase):
    def test_paths_and_label(self):
        self.assertEqual(ci_changes.select_release(["CHANGELOG.md", "crates/hub-app/src/lib.rs"], [])[0], False)
        self.assertEqual(ci_changes.select_release(["docs/ci.md"], ["release-dry-run"])[0], True)
        self.assertEqual(ci_changes.select_release(["docs/ci.md"], ["bug"])[0], False)
        self.assertEqual(ci_changes.select_release(["firmware/s31hub/Cargo.toml"], [])[0], False)
        for f in ("boards/boards/x.toml", "tools/golden/release-manifest-tbr.json", "keys/x.pem",
                  "tools/release-images.py", "tools/make-otadata.py", "firmware/linux/Dockerfile"):
            self.assertEqual(ci_changes.select_release([f], [])[0], True, f)
        # The images' inputs: ci.yml's image jobs build them and run the release dry run per board.
        for f in ("tools/build-hub-firmware.sh", "firmware/hub/Cargo.toml", "firmware/hub/sdkconfig.pr2",
                  "Cargo.lock", "firmware/gw90/partitions.csv", "firmware/hub/.cargo/config.toml"):
            self.assertEqual(ci_changes.select_release([f], [])[0], False, f)

    def test_no_labeled_trigger(self):
        # A run started by an unrelated label would skip every job and replace a
        # failed dry run's checks on the same commit; the label is read on each push.
        text = (ROOT / ".github/workflows/hub-release.yml").read_text()
        on = text.split("\non:\n", 1)[1].split("\npermissions:", 1)[0]
        self.assertNotRegex("\n".join(l.split("#", 1)[0] for l in on.splitlines()), r"\blabeled\b")
        self.assertNotRegex(jobs("hub-release.yml")["changes"], r"\n        if:")

    def test_every_tool_the_release_runs_selects_it_or_a_ci_job(self):
        # A build script the release runs is run by ci.yml's jobs too (they select themselves);
        # the selection and main's report are checked by the always-run job's tests.
        elsewhere = ("tools/ci-changes.py", "tools/ci-main-report.sh")
        text = (ROOT / ".github/workflows/hub-release.yml").read_text()
        for ref in sorted(set(re.findall(r"\btools/[A-Za-z0-9_.-]+", text))):
            f = example_file(ref)
            if f is not None and ref not in elsewhere:
                self.assertTrue(ci_changes.select_release([f], [])[0] or ci_changes.ci_keys(f), ref)

    def test_nightly_not_on_every_push_to_main(self):
        text = (ROOT / ".github/workflows/hub-release.yml").read_text()
        on = text.split("\non:\n", 1)[1].split("\npermissions:", 1)[0]
        self.assertRegex(on, r"schedule:\n\s+- cron:")
        self.assertNotRegex("\n".join(l.split("#", 1)[0] for l in on.splitlines()), r"branches:")


class FuzzSelection(unittest.TestCase):
    def test_a_parser_crate_selects_the_targets_that_reach_it(self):
        picked = ci_changes.select_fuzz(["crates/hub-ezsp/src/ash/codec.rs"])
        self.assertTrue({"ash_frame", "ash_link", "ezsp_frame"} <= set(picked))
        self.assertNotIn("hub_dns", picked)
        self.assertNotIn("znp_frame", picked)

    def test_a_target_its_seeds_and_the_shared_modules(self):
        self.assertEqual(list(ci_changes.select_fuzz(["fuzz/fuzz_targets/mdns.rs", "fuzz/seeds/hub_dns/a"])),
                         ["hub_dns", "mdns"])
        engine = set(ci_changes.select_fuzz(["fuzz/src/engine.rs"]))
        self.assertIn("zcl_engine", engine)
        self.assertNotIn("ash_frame", engine)
        self.assertEqual(list(ci_changes.select_fuzz(["fuzz/Cargo.toml"])), ci_changes.fuzz_targets())

    def test_tests_docs_and_unrelated_code_select_nothing(self):
        self.assertEqual(ci_changes.select_fuzz(["crates/hub-ezsp/tests/x.rs", "fuzz/README.md", "fuzz/status.py",
                                                 "docs/ci.md", "tools/ci-changes.py"]), {})

    def test_every_target_reaches_a_crate(self):
        uses = ci_changes.target_uses(ci_changes.crate_graph())
        self.assertEqual(sorted(uses), ci_changes.fuzz_targets())
        for t, crates in uses.items():
            self.assertTrue(any(c.startswith(("crates/", "tools/")) for c in crates), t)


class Events(unittest.TestCase):
    def test_other_events_run_everything(self):
        import contextlib
        import io
        out = io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(io.StringIO()):
            ci_changes.main(["ci", "--event", "push"])
            ci_changes.main(["release", "--event", "push"])
            ci_changes.main(["fuzz", "--event", "schedule"])
        lines = out.getvalue().splitlines()
        self.assertTrue(all(line.endswith("=true") for line in lines if not line.startswith("targets=")))
        self.assertEqual(lines[-1], "targets=" + " ".join(ci_changes.fuzz_targets()))


if __name__ == "__main__":
    unittest.main()
