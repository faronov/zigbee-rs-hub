"""The IRAM heap's checks (docs/iram-heap.md): tools/check-iram-heap.py on
machine code it must refuse and data it must not take for code,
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
CODE, DATA = 0x400D1000, 0x3F400000
ENTRY, RETW, NOP = 0x004136, 0x000090, 0x0020F0
S32C1I, L8UI, L32I = 0x00E322, 0x000322, 0x002322
JX = 0x0002A0
ADDX4, ADDX8, L32I_A2 = 0xA02280, 0xB02280, 0x002222  # a2 = a2 << 2 + a8, a2 << 3 + a8; a2 = [a2]


def j(at: int, to: int) -> int:
    return (to - at - 4 & 0x3FFFF) << 6 | 0x06


def beqz(at: int, to: int) -> int:
    return (to - at - 4 & 0xFFF) << 12 | 0x216


def call8(at: int, to: int) -> int:
    return ((to - (at & ~3) - 4 >> 2) & 0x3FFFF) << 6 | 0x25


def l32r(at: int, literal: int) -> int:
    return ((literal - (at + 3 & ~3) >> 2) & 0xFFFF) << 8 | 0x81


def ins(*words: int) -> bytes:
    """24-bit instructions."""
    return b"".join(w.to_bytes(3, "little") for w in words)


def run(code: bytes, symbols=None, allow="", data=b"", other=()) -> list[str]:
    """The check on `code` at CODE; `symbols`: name -> (offset, size)."""
    symbols = {RUST: (0, len(code))} if symbols is None else symbols
    image = check.Image([(CODE, code)], [(DATA, data)], [check.Symbol(CODE + at, size, True, name) for name, (at, size) in symbols.items()], dict(other))
    reviewed = check.review(allow)
    scan = check.Scan(image, reviewed)
    return scan.errors + check.problems(scan.hits(), set(check.NEEDED) | set(symbols), reviewed) + scan.references()


class ScanTests(unittest.TestCase):
    def test_plain_code_passes(self):
        # A padded end, and a call that does not return as the last instruction.
        self.assertEqual(run(ins(ENTRY, L8UI, L32I, RETW) + b"\0\0\0\0" + ins(ENTRY, call8(CODE + 19, CODE)) + b"\0\0", {RUST: (0, 12), "f": (16, 6)}), [])

    def test_what_iram_does_not_take_is_refused_in_rust(self):
        for word, kind in ((S32C1I, "s32c1i"), (0x00B322, "l32ai"), (0x00F322, "s32ri"), (0x000313, "fpu"), (0x014313, "fpu"), (0x580320, "fpu"),
                           (0x000302, "a0"), (0x005302, "a0"), (0x009302, "a0"), (0x480234, "mac16"), (0x900204, "mac16")):
            with self.subTest(word=hex(word)):
                self.assertEqual(run(ins(ENTRY, word, RETW)), [f"{kind}: 1 in Rust function {RUST}"])

    def test_c_code_needs_its_reviewed_number(self):
        one, two = ins(ENTRY, S32C1I, RETW), ins(ENTRY, S32C1I, S32C1I, RETW)
        f = lambda code, allow="": run(code, {"eloop_run": (0, len(code))}, allow)
        self.assertRegex(f(one)[0], "s32c1i: 1 in eloop_run, not in iram-heap-c.txt")
        self.assertEqual(f(one, "s32c1i eloop_run 1 # its own state"), [])
        # One more in a function that has been reviewed is a new one.
        self.assertRegex(f(two, "s32c1i eloop_run 1")[0], "s32c1i: 2 in eloop_run, 1 reviewed")
        self.assertEqual(f(ins(ENTRY, RETW), "fpu eloop_run 1"), ["fpu: eloop_run is listed in iram-heap-c.txt and has none (stale)"])
        # Never for Rust, nor for a value the handler would lose.
        self.assertTrue(run(one, allow=f"s32c1i {RUST} 1"))
        for line in ("a0 f 1", "s32c1i f", "fpu f 1\nfpu f 1"):
            with self.assertRaises(SystemExit):
                check.review(line)

    def test_code_behind_a_branch_is_read_from_its_target(self):
        # One byte of padding before the target: a listing read from the start is out of step.
        for branch in (beqz, j):
            code = ins(ENTRY, branch(CODE + 3, CODE + 10), RETW) + b"\x36" + ins(S32C1I, RETW)
            self.assertIn(f"s32c1i: 1 in Rust function {RUST}", run(code))
        self.assertEqual(run(ins(ENTRY, beqz(CODE + 3, CODE + 10), RETW) + b"\0" + ins(L32I, RETW)), [])

    def test_code_without_a_size_or_a_symbol_is_read(self):
        # FreeRTOS's assembly has symbols without a size, the Wi-Fi libraries' static functions have none.
        self.assertRegex(run(ins(NOP, 0x000313, 0x003000) + b"\0\0\0", {"_xt_coproc_exc": (0, 0)})[0], "fpu: 1 in _xt_coproc_exc")
        code = ins(ENTRY, NOP, NOP, RETW) + ins(ENTRY, S32C1I, NOP, RETW)
        for data in (b"", (CODE + 12).to_bytes(4, "little")):
            self.assertRegex(run(code, {"f": (0, 12)}, data=data)[0], r"s32c1i: 1 in f\+static")

    def test_what_nothing_reaches_must_be_harmless(self):
        code = ins(ENTRY, RETW) + b"\0\0" + ins(NOP, NOP, NOP, RETW)
        f = {"f": (0, 6), "g": (20, 6)}
        code += ins(ENTRY, RETW) + b"\0\0"
        self.assertEqual(run(code, f), [])  # Nothing in it that could hide one.
        hidden = code[:11] + ins(S32C1I) + code[14:]
        self.assertRegex(run(hidden, f)[0], "that nothing reaches could hide .*s32c1i")
        # A literal is explained by the code that loads it.
        pool = S32C1I.to_bytes(4, "little")
        self.assertEqual(run(pool + ins(ENTRY, l32r(CODE + 7, CODE), RETW), {"f": (4, 9)}), [])
        self.assertRegex(run(pool + ins(ENTRY, NOP, RETW), {"f": (4, 9)})[0], "could hide .*s32c1i")

    def test_reviewed_code_that_nothing_leads_to_is_scanned(self):
        """An exempted gap once took any bytes of its length."""
        body = lambda *w: ins(ENTRY, RETW, *w, RETW)
        f = {"f": (0, len(body(NOP, NOP)))}
        self.assertEqual(run(body(NOP, NOP), f, "code f+0x6"), [])
        self.assertRegex(" ".join(run(body(NOP, S32C1I), f, "code f+0x6")), "s32c1i: 1 in f, not in iram-heap-c.txt")
        for line, why in (("code f+0x0", "stale"), ("code f+0x40", "behind its end"), ("code nobody+0x6", "0 functions of that name")):
            self.assertIn(why, " ".join(run(body(NOP, NOP), f, line)))
        with self.assertRaises(SystemExit):
            check.review("gap f 6")

    def test_a_computed_jump_needs_its_own_table(self):
        at = lambda *offsets: b"".join((CODE + o).to_bytes(4, "little") for o in offsets)
        pool = DATA.to_bytes(4, "little") + at(28)
        # a8: the table; a2: its index; a2 = the word: `jx a2`.
        load = [l32r(CODE + 11, CODE), ADDX4, L32I_A2]
        code = pool + ins(ENTRY, *load, JX, NOP, S32C1I, RETW)
        f = {RUST: (8, len(code))}
        self.assertIn(f"s32c1i: 1 in Rust function {RUST}", run(code, f, data=at(26)))
        self.assertIn("a table (0x3f400000) that is not its function's", run(code, f)[0])
        # Kept on the stack meanwhile, past a call, or copied.
        kept = pool + ins(ENTRY, l32r(CODE + 11, CODE), 0x046182, call8(CODE + 17, CODE + 8), 0x042182, ADDX4, L32I_A2, JX, NOP, RETW)
        self.assertEqual(run(kept, {RUST: (8, len(kept))}, data=at(32)), [])
        # Astra's case: a jump with a known target does not vouch for another one.
        two = lambda second: pool + ins(ENTRY, beqz(CODE + 11, CODE + 20), l32r(CODE + 14, CODE + 4), 0x0008A0) + second + b"\0" * 5 + ins(RETW)
        long_branch = two(ins(RETW))
        self.assertEqual(run(long_branch, {RUST: (8, len(long_branch))}), [])
        unknown = two(ins(JX))
        self.assertEqual(run(unknown, {RUST: (8, len(unknown))}), [f"{CODE + 20:#x} in {RUST}: a computed jump to anything"])

    def test_a_jump_must_be_known_on_every_way_to_it(self):
        pool = lambda *a: b"".join(x.to_bytes(4, "little") for x in a)
        JX_A8 = 0x0008A0
        go = lambda code, at, **k: " ".join(run(code, {RUST: (at, len(code))}, **k))
        # `beqz` goes round the load of the table's address.
        code = pool(DATA) + ins(ENTRY, beqz(CODE + 7, CODE + 13), l32r(CODE + 10, CODE), ADDX4, L32I_A2, JX, NOP, RETW)
        self.assertIn("a computed jump to anything", go(code, 4, data=pool(CODE + 25)))
        # Astra's two: a constant and an undefined way, a constant and one outside the function.
        code = pool(CODE + 20, 0) + ins(ENTRY, beqz(CODE + 11, CODE + 17), l32r(CODE + 14, CODE), JX_A8, RETW)
        self.assertIn("a computed jump to anything", go(code, 8))
        code = pool(CODE + 26, 0x40300000) + ins(ENTRY, beqz(CODE + 11, CODE + 20), l32r(CODE + 14, CODE), j(CODE + 17, CODE + 23), l32r(CODE + 20, CODE + 4), JX_A8, RETW)
        self.assertIn("a constant (0x40300000) that is not its function's", go(code, 8))
        # A table and another function's.
        code = pool(DATA, DATA + 8) + ins(ENTRY, beqz(CODE + 11, CODE + 20), l32r(CODE + 14, CODE), j(CODE + 17, CODE + 23), l32r(CODE + 20, CODE + 4), ADDX4, L32I_A2, JX, NOP, RETW)
        self.assertIn("a table (0x3f400008) that is not its function's", go(code, 8, data=pool(CODE + 35, 0, 0x40300000)))

    def test_a_table_ends_where_the_next_one_begins(self):
        """Two matches of a function, their tables side by side: the first
        jump does not lead into the second match, past its table's load."""
        pool = lambda *a: b"".join(x.to_bytes(4, "little") for x in a)
        first = [ENTRY, l32r(CODE + 11, CODE), ADDX4, L32I_A2, 0x002382, JX]  # From 8. a8 is something else then.
        second = [NOP, l32r(CODE + 29, CODE + 4), NOP, ADDX4, L32I_A2, JX, RETW]  # From 26; behind the load: 32.
        code = pool(DATA, DATA + 4) + ins(*first, *second)
        data = pool(CODE + 26, CODE + 44, CODE + 32)
        self.assertEqual(run(code, {RUST: (8, len(code))}, data=data), [])

    def test_a_reviewed_jump_has_to_fit(self):
        # a8 = h, a2 = a8 + 8 * index; the targets h+0x10 and h+0x18.
        code = (CODE + 4).to_bytes(4, "little") + ins(l32r(CODE + 4, CODE), ADDX8, JX)
        code += b"\0" * (20 - len(code)) + (ins(NOP, 0x003000) + b"\0\0") * 2 + b"\0" * 4
        h, x = {"h": (4, 0), "next": (40, 0)}, ins(0x003000) + b"\0"
        go = lambda line, code=code: " ".join(run(code + x, h, line))
        self.assertIn("plus an index, for which no line", go(""))
        self.assertEqual(go("slots h+0x6 h+0x10 8 2"), "")
        for line, why in (("slots h+0x6 h+0x10 8 4", "no line of iram-heap-c.txt fits"),  # one of them is in `next`
                          ("slots h+0x6 h+0x12 8 2", "no line of iram-heap-c.txt fits"),
                          ("slots h+0x6 h+0x80 8 2", "h+0x80 in iram-heap-c.txt: behind its end"),
                          ("slots nobody+0x6 h+0x10 8 2", "0 functions of that name"),
                          ("slots h+0x6 h+0x10 8 2\nslots h+0x0 h+0x10 8 2", "slots h+0x0 in iram-heap-c.txt: no jump there that needs it (stale)")):
            with self.subTest(line=line):
                self.assertIn(why, go(line))
        self.assertIn("s32c1i: 1 in h", go("slots h+0x6 h+0x10 8 2", code[:28] + ins(S32C1I) + code[31:]))
        for line in ("slots h 6 3 1", "slots h+0x6 h+0x10 0 2", "slots h+0x6 h+0x10 8 2\nslots h+0x6 h+0x10 8 2"):
            with self.assertRaises(SystemExit):
                check.review(line)

    def test_a_reading_out_of_step_is_an_error(self):
        # Into the middle of an instruction, and code over a literal.
        self.assertIn("two readings of the same bytes", " ".join(run(ins(ENTRY, beqz(CODE + 3, CODE + 7), NOP, NOP, RETW))))
        self.assertIn("code, and the literal of", " ".join(run(ins(NOP, l32r(CODE + 3, CODE), RETW))))
        self.assertIn("no instruction", run(ins(ENTRY) + b"\x0f\0\0" + ins(RETW))[0])

    def test_objdump_has_to_agree(self):
        scan = check.Scan(check.Image([(CODE, ins(ENTRY, S32C1I, RETW))], [], [check.Symbol(CODE, 9, True, "f")], {}), check.review(""))
        listing = "400d1000:\t004136        \tentry\ta1, 32\n400d1003:\t00e322        \ts32c1i\ta2, a3, 0\n"
        self.assertEqual(check.compare(scan, listing), (2, []))
        self.assertEqual(len(check.compare(scan, listing.replace("s32c1i", "s32i"))[1]), 1)

    def test_calls_are_found_whoever_shares_the_literal(self):
        other = {"memcmp": 0x4000C260, "pthread_once": 0x400E0000}
        pool = other["memcmp"].to_bytes(4, "little") + other["pthread_once"].to_bytes(4, "little")
        body = lambda at: ins(ENTRY, l32r(at + 3, CODE), l32r(at + 6, CODE + 4), RETW)
        code = pool + body(CODE + 8) + body(CODE + 20)
        # C may call pthread_once (on its statics), nothing the ROM's memcmp.
        self.assertEqual(run(code, {RUST: (8, 12), "nvs_open": (20, 12)}, other=other), [f"{RUST} uses memcmp", f"{RUST} uses pthread_once", "nvs_open uses memcmp"])
        self.assertEqual(run(ins(ENTRY, call8(CODE + 3, 0x400E0000), RETW), other=other), [f"{RUST} uses pthread_once"])

    def test_the_control_needs_every_function(self):
        names = {k: [f"_RNvC_14s32c1i_control{len(f)}{f}" for f, kind in check.CONTROL.items() if kind == k] for k in check.KINDS}
        self.assertEqual(check.control(names), [])
        source = (ROOT / "tools/s32c1i-control/src/lib.rs").read_text()
        self.assertEqual(set(re.findall(r"^pub (?:extern \"C\" )?fn (\w+)", source, re.M)), set(check.CONTROL))
        names["s32c1i"].pop()
        self.assertEqual(check.control(names), ["update (s32c1i)"])

    def test_the_image_needs_the_components_functions(self):
        hits = {k: {} for k in check.KINDS}
        self.assertEqual(check.problems(hits, set(check.NEEDED) - {"__wrap_memmove"}, check.review("")), ["__wrap_memmove is not in the image"])


class OptionTests(unittest.TestCase):
    def test_an_image_with_the_heap_has_every_part_of_it(self):
        """sdkconfig, component, web UI row, compiler flags and CI scan go together; the other images have none."""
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
                "web row": '"iram-heap"' in text,
                "flags": "target-feature=-s32c1i,-fp" in flags,
                "scan": job.is_file() and "tools/check-iram-heap.py" in job.read_text(),
                "sdkconfig check": job.is_file() and "check_lite_sdkconfig" in job.read_text() and "firmware/gateway/sdkconfig.iram-heap" in text,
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
