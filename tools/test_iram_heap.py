"""The IRAM heap's checks (docs/iram-heap.md): tools/check-iram-heap.py on
listings with the code it must refuse and the data it must not take for code,
and firmware/components/iram_heap/words.c against the C library on the host."""

import importlib.util
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
COMPONENT = ROOT / "firmware/components/iram_heap"
spec = importlib.util.spec_from_file_location("check_iram_heap", ROOT / "tools/check-iram-heap.py")
check = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check)

RUST = "_ZN3hub3run17h0123456789abcdefE"
NEEDED = {"__wrap_memcmp", "__wrap_memmove", "__atomic_compare_exchange_4", "LoadStoreErrorHandler", "AlignmentErrorHandler"}


def listing(addr: int, code: list[str]) -> tuple[str, int]:
    """`objdump -d` lines of 3-byte instructions from `addr`, and their size."""
    return "".join(f"{addr + 3 * i:8x}:\t000000        \t{c}\n" for i, c in enumerate(code)), 3 * len(code)


def scan(code: list[str], name: str = RUST, targets=(), allow="", addr: int = 0x400D1000) -> list[str]:
    text, size = listing(addr, code)
    hits = check.scan([(addr, size, name)], check.instructions(text), set(targets))
    return check.problems(hits, NEEDED | {name}, check.allowed(allow))


class ScanTests(unittest.TestCase):
    def test_plain_code_passes(self):
        self.assertEqual(scan(["entry\ta1, 32", "l8ui\ta2, a3, 0", "s16i\ta2, a3, 2", "l32i\ta0, a1, 0", "retw"]), [])

    def test_what_iram_does_not_take_is_refused_in_rust(self):
        for op, kind in (("s32c1i\ta2, a3, 0", "s32c1i"), ("lsi\tf1, a3, 0", "fpu"), ("ssip\tf1, a3, 4", "fpu"), ("ssx\tf0, a3, a2", "fpu"),
                         ("l8ui\ta0, a3, 0", "a0"), ("s16i\ta0, a3, 0", "a0"), ("mula.da.ll.ldinc\tm0, a2, m1, a3", "mac16"), ("lddec\tm0, a2", "mac16")):
            with self.subTest(op=op):
                self.assertEqual(scan(["entry\ta1, 32", op, "retw"]), [f"{kind}: 1 in Rust function {RUST}"])

    def test_a_c_function_needs_its_line_in_the_list(self):
        code = ["entry\ta1, 32", "s32c1i\ta2, a3, 0", "retw"]
        self.assertRegex(scan(code, "eloop_run")[0], "eloop_run, not in iram-heap-c.txt")
        self.assertEqual(scan(code, "eloop_run", allow="s32c1i eloop_run # its own state"), [])
        # Never for a value the handler would lose, nor for Rust.
        self.assertTrue(scan(["entry\ta1, 32", "l8ui\ta0, a3, 0", "retw"], "f", allow="a0 f"))
        self.assertTrue(scan(code, allow=f"s32c1i {RUST}"))

    def test_a_stale_line_is_refused(self):
        self.assertEqual(scan(["entry\ta1, 32", "retw"], "f", allow="fpu f"), ["fpu: f is listed in iram-heap-c.txt and has none (stale)"])

    def test_data_after_the_code_is_not_code(self):
        self.assertEqual(scan(["entry\ta1, 32", "retw", "s32c1i\ta2, a3, 0"]), [])

    def test_code_behind_a_branch_and_a_jump_table_is_scanned(self):
        behind = ["entry\ta1, 32", "beqz\ta2, 400d1009 <x>", "retw", "lsi\tf1, a3, 0", "retw"]
        self.assertEqual(len(scan(behind)), 1)
        table = ["entry\ta1, 32", "jx\ta2", "retw", "lsi\tf1, a3, 0", "retw"]
        self.assertEqual(len(scan(table, targets=[0x400D1009])), 1)
        self.assertEqual(scan(table), [])

    def test_calls_by_address_are_found(self):
        text, size = listing(0x400D1000, ["entry\ta1, 32", "l32r\ta8, 400d0ff0 <pool> (4000c260 <memcmp>)", "callx8\ta8", "call8\t400e0000 <pthread_once>", "retw"])
        ins, at = check.instructions(text), {0x4000C260: "memcmp", 0x400E0000: "pthread_once"}
        word = {0x400D0FF0: 0x4000C260}.get
        refs = lambda name: check.references([(0x400D1000, size, name)], ins, at, word)
        self.assertEqual(refs(RUST), [f"{RUST} uses memcmp", f"{RUST} uses pthread_once"])
        # C may call pthread_once (on its statics), nothing the ROM's memcmp.
        self.assertEqual(refs("nvs_open"), ["nvs_open uses memcmp"])

    def test_the_image_needs_the_components_functions(self):
        self.assertIn("__wrap_memmove is not in the image", check.problems({}, NEEDED - {"__wrap_memmove"}, {}))


class OptionTests(unittest.TestCase):
    def test_an_image_with_the_heap_has_every_part_of_it(self):
        """sdkconfig, component, compiler flags and CI scan go together; the other images have none."""
        with_heap = []
        for cargo in sorted((ROOT / "firmware").glob("*/Cargo.toml")):
            crate = cargo.parent
            config = crate / ".cargo/config.toml"
            if not config.is_file():
                continue
            text = cargo.read_text()
            flags = re.search(r"^rustflags = .*", config.read_text(), re.M)[0]
            job = ROOT / f"tools/ci/{crate.name}.sh"
            parts = {
                "sdkconfig": "firmware/gateway/sdkconfig.iram-heap" in text,
                "component": "../components/iram_heap" in text,
                "flags": "target-feature=-s32c1i,-fp" in flags,
                "scan": job.is_file() and "tools/check-iram-heap.py" in job.read_text(),
            }
            with self.subTest(image=crate.name):
                self.assertEqual(len(set(parts.values())), 1, parts)
            if parts["sdkconfig"]:
                with_heap.append(crate.name)
        self.assertEqual(with_heap, ["gw03"])


@unittest.skipUnless(shutil.which("cc"), "no C compiler")
class HostTests(unittest.TestCase):
    def test_words(self):
        # Built under target/ (ignored), not the system's temporary directory.
        (ROOT / "target").mkdir(exist_ok=True)
        with tempfile.TemporaryDirectory(dir=ROOT / "target") as d:
            exe = Path(d) / "test_host"
            subprocess.run(["cc", "-std=gnu11", "-O2", "-Wall", "-Werror", "-fno-builtin", "-DIRAM_HEAP_HOST_TEST", "-I", str(COMPONENT / "test"),
                            str(COMPONENT / "words.c"), str(COMPONENT / "test/test_host.c"), "-o", str(exe)], check=True)
            done = subprocess.run([str(exe)], capture_output=True, text=True)
            self.assertEqual((done.returncode, done.stdout), (0, "ok\n"))


if __name__ == "__main__":
    unittest.main()
