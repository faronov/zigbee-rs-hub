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
MEMW = 0x0020C0
ADDX2, ADDX4, ADDX8 = 0x909280, 0xA09280, 0xB09280  # a9 = (a2 << 1, 2, 3) + a8
L32I_A9, JX = 0x002922, 0x0002A0  # a2 = [a9]; jx a2
MOVI_A3_1 = 0x01A032


def j(at: int, to: int) -> int:
    return (to - at - 4 & 0x3FFFF) << 6 | 0x06


def beqz(at: int, to: int) -> int:
    return (to - at - 4 & 0xFFF) << 12 | 0x216


def call8(at: int, to: int) -> int:
    return ((to - (at & ~3) - 4 >> 2) & 0x3FFFF) << 6 | 0x25


def l32r(at: int, literal: int) -> int:
    return ((literal - (at + 3 & ~3) >> 2) & 0xFFFF) << 8 | 0x81


def bltu(at: int, to: int, r=3) -> int:
    """To `to` if a3 < a2 (`r` 11: BGEU, a3 >= a2)."""
    return (to - at - 4 & 0xFF) << 16 | r << 12 | 0x327


def words(*w: int) -> bytes:
    return b"".join((x & 0xFFFFFFFF).to_bytes(4, "little") for x in w)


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

    # GCC's jump table from CODE + 4: a3 = 1; if (a3 < a2) goto default (CODE + 25); goto table[a2] (28 or 31).
    HEAD = [ENTRY, MOVI_A3_1, bltu(CODE + 10, CODE + 25)]
    TABLE = [l32r(CODE + 13, CODE), ADDX4, L32I_A9, JX]
    CASES = [RETW, RETW, S32C1I, RETW]
    ENTRIES = words(CODE + 28, CODE + 31)

    def jump(self, head=None, table=None, cases=None, data=ENTRIES, allow="", more=b"", name=RUST) -> str:
        code = words(DATA) + ins(*(head or self.HEAD), *(table or self.TABLE), *(cases or self.CASES)) + more
        return " ".join(run(code, {name: (4, len(code) - 4)}, allow, data=data))

    def test_gccs_jump_table_is_read(self):
        """Each case is read, and nothing behind the bound."""
        self.assertEqual(self.jump(), f"s32c1i: 1 in Rust function {RUST}")
        self.assertEqual(self.jump(data=self.ENTRIES + words(0, 0x40300000)), f"s32c1i: 1 in Rust function {RUST}")
        good = dict(cases=[RETW, RETW, L32I, RETW])
        self.assertEqual(self.jump(**good), "")
        # NOP and MEMW between; the bound in the check; the check that jumps over `j default`.
        self.assertEqual(self.jump(table=[l32r(CODE + 13, CODE), ADDX4, L32I_A9, MEMW, JX], head=[ENTRY, MOVI_A3_1, bltu(CODE + 10, CODE + 28)],
                                   data=words(CODE + 31, CODE + 34), **good), "")
        self.assertEqual(self.jump(head=[ENTRY, NOP, (CODE + 25 - CODE - 14) << 16 | 0x22F6], **good), "")  # bgeui a2, 2
        over = [bltu(CODE + 10, CODE + 16, 11), j(CODE + 13, CODE + 31), NOP, l32r(CODE + 19, CODE), ADDX4, L32I_A9, JX]
        self.assertEqual(self.jump(head=[ENTRY, MOVI_A3_1], table=over, data=words(CODE + 34, CODE + 37), **good), "")
        self.assertEqual(self.jump(head=[ENTRY, MOVI_A3_1], table=[0x0222B6, *over[1:]], data=words(CODE + 34, CODE + 37), **good), "")  # bltui a2, 2

    def test_a_computed_jump_is_that_table_or_an_error(self):
        """The review's cases among them: a scale that is dropped, a register
        that a loop changes, a spill overwritten through a copy of a1."""
        l32i_a8_spill, far = 0x042182, words(CODE + 28, 0x40300000)
        for name, case, why in (
            ("addx2", dict(table=[self.TABLE[0], ADDX2, *self.TABLE[2:]]), "no ADDX4"),
            ("addx8", dict(table=[self.TABLE[0], ADDX8, *self.TABLE[2:]]), "no ADDX4"),
            ("one entry of two", dict(data=far), "not each of its 2 entries"),
            ("no second entry", dict(data=words(CODE + 28)), "not each of its 2 entries"),
            ("no table", dict(table=[l32r(CODE + 13, CODE - 4), *self.TABLE[1:]]), "not each of its 2 entries"),
            ("not at offset 0", dict(table=[*self.TABLE[:2], 0x012922, JX]), "no load at offset 0"),
            ("another register", dict(table=[*self.TABLE[:3], 0x0004A0]), "no load at offset 0"),
            ("no check", dict(head=[ENTRY, MOVI_A3_1, NOP]), "no bounds check"),
            ("the sum elsewhere", dict(table=[self.TABLE[0], 0xA04280, *self.TABLE[2:]]), "no ADDX4"),
            ("the table elsewhere", dict(table=[self.TABLE[0] ^ 0xF0, *self.TABLE[1:]]), "no L32R"),
            ("the table over the index", dict(table=[self.TABLE[0] ^ 0xA0, 0xA09220, *self.TABLE[2:]]), "no L32R"),
            ("another index in BGEUI", dict(head=[ENTRY, NOP, (CODE + 25 - CODE - 14) << 16 | 0x24F6]), "no bounds check"),
            ("another index checked", dict(head=[ENTRY, MOVI_A3_1, bltu(CODE + 10, CODE + 25) ^ 0x60]), "no bounds check"),
            ("a check that leads there both ways", dict(head=[ENTRY, MOVI_A3_1, bltu(CODE + 10, CODE + 13)]), "both ways"),
            ("no constant bound", dict(head=[ENTRY, L32I ^ 0x0010, bltu(CODE + 10, CODE + 25)]), "no bounds check with a constant"),
            ("a negative bound", dict(head=[ENTRY, 0xFFAF32, bltu(CODE + 10, CODE + 25)]), "no bounds check with a constant"),
            ("a spill for the table", dict(table=[l32i_a8_spill, *self.TABLE[1:]]), "no L32R"),
            ("a constant", dict(table=[NOP, NOP, l32r(CODE + 19, CODE) ^ 0xA0, JX]), "no load"),
            ("nothing known", dict(table=[NOP, NOP, NOP, JX]), ""),
        ):
            with self.subTest(name):
                self.assertRegex(self.jump(**case), rf"{CODE + 22:#x} in \S+: a computed jump that is not GCC's jump table \(.*{why}.*\) and not listed")

    def test_the_bound_is_what_the_straight_line_before_the_check_puts_there(self):
        nop_n = b"\x3d\xf0"
        def go(head: bytes) -> str:
            at = CODE + 7 + len(head)
            code = words(DATA) + ins(ENTRY) + head + ins(bltu(at, at + 15), l32r(at + 3, CODE), ADDX4, L32I_A9, JX, RETW, RETW, RETW)
            return " ".join(run(code, {RUST: (4, len(code) - 4)}, data=words(at + 18, at + 21)))
        movi_n = lambda v: ((v & 15) << 12 | 0x30C | (v & 0x70)).to_bytes(2, "little")
        self.assertEqual(go(movi_n(1) + nop_n), "")
        self.assertEqual(go(ins(MOVI_A3_1, MEMW)), "")
        for name, head in (("negative", movi_n(-1) + nop_n), ("written since", ins(MOVI_A3_1, 0x002432)), ("a call since", ins(MOVI_A3_1, call8(CODE + 10, CODE + 4)))):
            with self.subTest(name):
                self.assertIn("no bounds check with a constant before it", go(head))

    def test_no_other_way_leads_into_a_jump_table(self):
        # From behind it (a loop) to its L32R, its ADDX4 and its JX, and past the MOVI to the check.
        for to, why in ((13, "other ways lead"), (16, "other ways lead"), (22, "other ways lead"), (10, "no bounds check with a constant")):
            with self.subTest(to=to):
                self.assertIn(why, self.jump(cases=[RETW, NOP, L32I, j(CODE + 34, CODE + to)]))
        # A call, and an entry of the table itself.
        self.assertIn("other ways lead", self.jump(cases=[RETW, call8(CODE + 28, CODE + 16), RETW, RETW]))
        self.assertIn("other ways lead", self.jump(data=words(CODE + 28, CODE + 16), cases=[RETW, RETW, RETW, RETW]))
        # The only way, but a branch.
        apart = [self.TABLE[0], j(CODE + 16, CODE + 22), RETW, *self.TABLE[1:]]
        self.assertIn("a branch leads", self.jump(head=[ENTRY, MOVI_A3_1, bltu(CODE + 10, CODE + 31)], table=apart, data=words(CODE + 34, CODE + 37)))
        # A table that no aligned load reads.
        code = words(DATA + 2) + ins(*self.HEAD, *self.TABLE, RETW, RETW, RETW, RETW)
        self.assertIn("not each of its 2 entries", " ".join(run(code, {RUST: (4, len(code) - 4)}, data=b"\0\0" + self.ENTRIES + b"\0\0")))

    def test_a_target_outside_the_code_is_an_error(self):
        """It was tried for ever, or dropped."""
        for branch in (j, beqz):
            self.assertIn(f"{CODE + 0x200:#x}: outside the image's code, reached from the branch at {CODE + 3:#x}", " ".join(run(ins(ENTRY, branch(CODE + 3, CODE + 0x200), RETW))))
        self.assertIn("outside the image's code, reached from the call", " ".join(run(ins(ENTRY, call8(CODE + 3, CODE + 0x200), RETW))))
        self.assertEqual(run(ins(ENTRY, call8(CODE + 3, CODE + 0x200), RETW), other={"ets_printf": CODE + 0x200}), [])
        self.assertIn("outside the image's code", " ".join(run(ins(ENTRY, j(CODE + 3, CODE + 0x200)), other={"ets_printf": CODE + 0x200})))

    def test_a_reviewed_jump_has_to_fit(self):
        # a8 = h, a2 = a8 + 8 * index; the targets h+0x10 and h+0x18.
        code = words(CODE + 4) + ins(l32r(CODE + 4, CODE), 0xB02280, JX)
        code += b"\0" * (20 - len(code)) + (ins(NOP, 0x003000) + b"\0\0") * 2 + b"\0" * 4
        h, x = {"h": (4, 0), "next": (40, 0)}, ins(0x003000) + b"\0"
        go = lambda line, code=code: " ".join(run(code + x, h, line))
        body = "8100008022b0a00200"
        self.assertIn("not listed in", go(""))
        self.assertEqual(go(f"jump h+0x6 {body} h+0x0 h+0x10 8 2"), "")
        for line, why in ((f"jump h+0x6 {body} h+0x0 h+0x10 8 4", "behind the end of h"),  # One of them is in `next`.
                          (f"jump h+0x6 {body} h+0x4 h+0x10 8 2", "what it loads is not h+0x4"),
                          (f"jump h+0x6 {body} h+0x0 h+0x80 8 2", "h+0x80 in iram-heap-c.txt: behind its end"),
                          (f"jump h+0x6 {body.replace('b0', 'a0')} h+0x0 h+0x10 8 2", f"its bytes are {body}"),
                          (f"jump nobody+0x6 {body} h+0x0 h+0x10 8 2", "0 functions of that name"),
                          (f"jump h+0x6 {body} h+0x0 h+0x10 8 2\njump h+0x3 {body} h+0x0 h+0x10 8 2", "the jump h+0x3 in iram-heap-c.txt: none there (stale)")):
            with self.subTest(line=line):
                self.assertIn(why, go(line))
        self.assertIn("s32c1i: 1 in h", go(f"jump h+0x6 {body} h+0x0 h+0x10 8 2", code[:28] + ins(S32C1I) + code[31:]))
        for line in ("jump h 6 3 1", f"jump h+0x6 {body} h+0x0 h+0x10 0 2", "jump h+0x6 a00200 h+0x0 h+0x10 8 2", f"table h+0x6 {body} 0"):
            with self.assertRaises(SystemExit):
                check.review(line)

    def test_a_reviewed_table_has_its_entries_read(self):
        head = [ENTRY, NOP, bltu(CODE + 10, CODE + 25)]  # The bound comes from elsewhere.
        body = (words(DATA) + ins(*head, *self.TABLE))[10:]
        body = (body[:4] + b"\0\0" + body[6:]).hex()
        go = lambda count, body=body: self.jump(head=head, name="f", allow=f"table f+0x12 {body} {count}")
        self.assertIn("s32c1i: 1 in f, not in", go(2))
        self.assertNotIn("computed jump", go(2))
        self.assertIn("not each of its 3 entries", go(3))
        self.assertIn("its bytes are", go(2, body.replace("a0", "90", 1)))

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
            # One job builds the three lite images.
            job = ROOT / f"tools/ci/{'lite' if crate.name in ('lite-znp', 'tipoe') else crate.name}.sh"
            parts = {
                "sdkconfig": "firmware/gateway/sdkconfig.iram-heap" in text,
                "component": "../components/iram_heap" in text,
                "web row": '"iram-heap"' in text,
                "flags": "target-feature=-s32c1i,-fp" in flags and "jump-tables=no" in flags,
                "scan": job.is_file() and re.search(rf"tools/check-iram-heap-image.sh {crate.name}$", job.read_text(), re.M) is not None,
                "sdkconfig check": job.is_file() and re.search(r"check_(lite|gw90|iram_heap)_sdkconfig", job.read_text()) is not None and "firmware/gateway/sdkconfig.iram-heap" in text,
            }
            with self.subTest(image=crate.name):
                self.assertEqual(len(set(parts.values())), 1, parts)
            if parts["sdkconfig"]:
                with_heap.append(crate.name)
        self.assertEqual(with_heap, ["gw03", "gw90", "lite", "lite-znp", "slzb06", "tipoe"])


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
