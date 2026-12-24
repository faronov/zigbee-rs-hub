"""tools/release-inputs.py: what the release's build jobs hand to its packaging (hub-release.yml)."""

import importlib.util
import json
from pathlib import Path
import re
import tempfile
import unittest

ROOT = Path(__file__).resolve().parent.parent
_spec = importlib.util.spec_from_file_location("release_inputs", ROOT / "tools/release-inputs.py")
ri = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(ri)

WORKFLOW = (ROOT / ".github/workflows/hub-release.yml").read_text()
COMMIT = "a" * 40


def job(name: str) -> str:
    return re.split(r"\n    (?=[a-z-]+:\n)", WORKFLOW.split(f"\n    {name}:\n", 1)[1], maxsplit=1)[0]


class Groups(unittest.TestCase):
    def test_every_released_image_is_in_one_group(self):
        built = [i for g in ri.GROUPS.values() for i in g["images"]]
        self.assertEqual(sorted(built), sorted(ri.images()))

    def test_every_updater_is_built_once(self):
        want = {f"{i['updater']['target_dir']}/{i['rust_target']}/release/zrh-safeboot"
                for i in ri.images().values() if i["updater"]}
        built = [e for g in ri.GROUPS for e in ri.elfs(g) if e.endswith("/zrh-safeboot")]
        self.assertEqual(sorted(built), sorted(want))

    def test_the_script_and_the_job_know_every_group(self):
        script = re.findall(r"^  ([a-z0-9-]+)\)$", (ROOT / "tools/release-group.sh").read_text(), re.M)
        self.assertEqual(script, list(ri.GROUPS))
        outputs = re.findall(r"^            ([a-z0-9-]+): \$\{\{ steps\.pack\.outputs\.([a-z0-9-]+) \}\}$",
                             job("images"), re.M)
        self.assertEqual(outputs, [(g, g) for g in ri.GROUPS])

    def test_every_linux_binarys_sum_reaches_the_release_set(self):
        for name, arches in (("linux", ["x86_64", "aarch64", "armv7"]), ("linux-mips", ["mips", "mipsel"])):
            text = job(name)
            self.assertIn(f"arch: [{', '.join(arches)}]", text)
            self.assertEqual(re.findall(r"^            (\w+): \$\{\{ steps\.sum\.outputs\.(\w+) \}\}$", text, re.M),
                             [(a, a) for a in arches])

    def test_without_the_dongle_max(self):
        self.assertEqual(set(ri.groups()) - set(ri.groups(donglem=False)), {"donglem"})

    def test_release_builds_run_on_githubs_runners(self):
        self.assertEqual(set(re.findall(r"runs-on: (.*)", WORKFLOW)), {"ubuntu-latest"})


class Handover(unittest.TestCase):
    """`pack` in every build job, `collect` in the packaging job."""

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.tmp = Path(tmp.name)
        self.artifacts, self.root = self.tmp / "artifacts", self.tmp / "root"
        self.psram = dict.fromkeys(ri.elfs("pr2")[:1] + ri.elfs("tbr-4mb"), "esp32s3")
        self.digests = {}
        for g in ri.GROUPS:
            tree = self.tmp / "build" / g
            for path in ri.elfs(g):
                self.write(tree / path, f"{g} {path}")
            for i in (ri.images()[n] for n in ri.GROUPS[g]["images"]):
                out = tree / i["target_dir"] / i["rust_target"] / "release/build/esp-idf-sys-1/out"
                self.write(out / "sdkconfig", f'CONFIG_APP_PROJECT_VER="{i["firmware"]}-1.2.3"\n')
                self.write(out / "build/bootloader/bootloader.bin", f"boot {g}")
            for pattern in ri.GROUPS[g].get("idf_tools", []):
                self.write(tree / pattern.replace("*", "v5"), "tool")
            self.write(tree / ri.CHECKED, json.dumps({e: ri.sha256(tree / e) for e in ri.elfs(g) if e in self.psram}))
            self.digests[g] = ri.pack(g, COMMIT, self.artifacts / (ri.ARTIFACT + g), tree)

    @staticmethod
    def write(path: Path, text: str):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def collect(self, **kw):
        return ri.collect(self.artifacts, COMMIT, self.digests, root=self.root, psram=self.psram, **kw)

    def fails(self, message: str, **kw):
        with self.assertRaisesRegex(ri.InputsError, message):
            self.collect(**kw)
        self.assertFalse(self.root.exists(), "nothing is put in place before everything is checked")

    def reindex(self, group: str, change):
        """A build job that recorded something else: its digest matches its index."""
        index = self.artifacts / (ri.ARTIFACT + group) / ri.INDEX
        data = json.loads(index.read_text())
        change(data)
        index.write_text(json.dumps(data))
        self.digests[group] = ri.sha256(index)

    def test_every_file_arrives_where_it_was_built(self):
        placed = self.collect()
        for g in ri.GROUPS:
            for path in ri.elfs(g):
                self.assertEqual((self.root / path).read_text(), f"{g} {path}")
        self.assertEqual({p: ri.sha256(self.root / p) for p in placed}, {p: e["sha256"] for p, e in placed.items()})

    def test_a_missing_group_fails(self):
        (self.artifacts / "release-image-gw03").rename(self.tmp / "gone")
        self.fails("missing: gw03")

    def test_a_group_without_a_digest_fails(self):
        del self.digests["gw03"]
        self.fails("gw03: its build job recorded no digest")

    def test_a_changed_file_fails(self):
        path = self.artifacts / "release-image-gw90" / ri.elfs("gw90")[0]
        path.write_text(path.read_text().swapcase())
        self.fails("gw90: .* is not the file its build job recorded")

    def test_a_changed_index_fails(self):
        digest = self.digests["gw90"]
        self.reindex("gw90", lambda d: d["files"].popitem())
        self.digests["gw90"] = digest
        self.fails("gw90: .* is not the one its build job recorded")

    def test_another_commit_fails(self):
        self.reindex("mp10", lambda d: d.update(commit="b" * 40))
        self.fails("mp10: made by group mp10 of commit b")

    def test_an_incomplete_group_fails(self):
        for suffix, what in (("/zrh-gw03", "zrh-gw03"), ("/bootloader.bin", "bootloader.bin")):
            with self.subTest(what):
                base = self.artifacts / "release-image-gw03"
                path = next(p for p in json.loads((base / ri.INDEX).read_text())["files"] if p.endswith(suffix))
                kept, entry = (base / path).read_bytes(), {}
                (base / path).unlink()
                self.reindex("gw03", lambda d: entry.update(d["files"].pop(path)))
                self.fails(f"gw03: missing .*{re.escape(what)}")
                (base / path).write_bytes(kept)
                self.reindex("gw03", lambda d: d["files"].update({path: entry}))
        self.collect()

    def test_a_file_that_is_not_the_groups_fails(self):
        self.write(self.artifacts / "release-image-gw03/tools/release-images.py", "x")
        self.fails("gw03: files .* differ from its index")
        self.reindex("gw03", lambda d: d["files"].update(
            {"tools/release-images.py": {"size": 1, "sha256": ri.hashlib.sha256(b"x").hexdigest()}}))
        self.fails("gw03: .*not the group's .*release-images.py")

    def test_an_elf_without_the_s32c1i_check_fails(self):
        self.reindex("pr2", lambda d: d.update(s32c1i={}))
        self.fails("target-pr2/.*: no S32C1I check")


if __name__ == "__main__":
    unittest.main()
