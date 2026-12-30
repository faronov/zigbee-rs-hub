"""tools/short_calls.py: what it rewrites, what it refuses, and that its comparison sees a changed program.

The second half needs ESP-IDF's assembler and linker: SHORT_CALLS_TOOLS=<…/bin/xtensa-esp32s3-elf->
(tools/ci/firmware.sh); it is skipped without."""

import json
import os
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

import tools.short_calls as sc

TOOLS = os.environ.get("SHORT_CALLS_TOOLS")


def function(name, literals, body, section=None):
    """A function as LLVM writes it."""
    pool = "".join(f"\t.literal .LCPI{n}, {v}\n" for n, v in literals)
    # The section of the data before it is opened once more in between.
    return (f"\t.section\t.rodata.before,\"a\",@progbits\n\t.literal_position\n{pool}\t.section\t.rodata.before,\"a\",@progbits\n\t.section\t{section or '.text.' + name},\"ax\",@progbits\n\t.p2align\t2\n"
            f"\t.type\t{name},@function\n{name}:\n\t.cfi_startproc\n\tentry\ta1, 48\n{body}\tretw.n\n"
            f".Lend_{name}:\n\t.size\t{name}, .Lend_{name}-{name}\n\t.cfi_endproc\n")


def lines(text):
    return text.rstrip("\n").split("\n")


def body(text):
    """The instructions of what `convert` makes of one function with this body."""
    lits = [("0_0", "callee"), ("0_1", "4242"), ("0_2", "table+4"), ("0_3", "second")]
    out, count = sc.convert(sc.settle(lines(function("f", lits, text))))
    a, b = out.index("\tentry\ta1, 48"), out.index("\tretw.n")
    return [" ".join(l.split()) for l in out[a + 1:b]], count, out


class Convert(unittest.TestCase):
    def test_load_and_call_become_a_call_and_the_literal_goes(self):
        got, count, out = body("\tl32r\ta8, .LCPI0_0\n\tmov.n\ta10, a2\n\tcallx8\ta8\n")
        self.assertEqual(got, ["mov.n a10, a2", "call8 callee"])
        self.assertEqual((count["short"], count["left"], count["literals"]), (1, 0, 1))
        self.assertFalse([l for l in out if ".LCPI0_0" in l])
        self.assertTrue([l for l in out if ".LCPI0_3" in l])

    def test_a_literal_with_another_reader_stays(self):
        got, _, out = body("\tl32r\ta10, .LCPI0_0\n\tl32r\ta8, .LCPI0_0\n\tcallx8\ta8\n")
        self.assertEqual(got, ["l32r a10, .LCPI0_0", "call8 callee"])
        self.assertTrue([l for l in out if l.startswith("\t.literal .LCPI0_0")])

    def test_left_alone(self):
        for why, text in {
            "read in between": "\tl32r\ta8, .LCPI0_0\n\ts32i\ta8, a1, 4\n\tcallx8\ta8\n",
            "changed in between": "\tl32r\ta8, .LCPI0_0\n\taddi\ta8, a8, 4\n\tcallx8\ta8\n",
            "a jump may arrive": "\tl32r\ta8, .LCPI0_0\n.LBB0_1:\n\tcallx8\ta8\n",
            "a jump leaves": "\tl32r\ta8, .LCPI0_0\n\tbeqz\ta2, .LBB0_1\n\tcallx8\ta8\n.LBB0_1:\n",
            "another call": "\tl32r\ta8, .LCPI0_0\n\tcallx8\ta9\n\tcallx8\ta8\n",
            "an argument register": "\tl32r\ta10, .LCPI0_0\n\tcallx8\ta10\n",
            "a register the caller keeps": "\tl32r\ta7, .LCPI0_0\n\tcallx8\ta7\n",
            "a number": "\tl32r\ta8, .LCPI0_1\n\tcallx8\ta8\n",
            "a place inside something": "\tl32r\ta8, .LCPI0_2\n\tcallx8\ta8\n",
            "inline assembly": "\tl32r\ta8, .LCPI0_0\n\t#APP\n\tmemw\n\t#NO_APP\n\tcallx8\ta8\n",
        }.items():
            with self.subTest(why):
                got, count, _ = body(text)
                self.assertEqual(got, [" ".join(l.split()) for l in lines(text)])
                self.assertEqual(count["short"], 0)

    def test_the_last_load_counts(self):
        got, _, _ = body("\tl32r\ta8, .LCPI0_0\n\tl32r\ta8, .LCPI0_3\n\tcallx8\ta8\n")
        self.assertEqual(got, ["l32r a8, .LCPI0_0", "call8 second"])

    def test_unknown_things_end_the_build(self):
        for text in ("\tl32e\ta8, a1, -4\n", "\t.org\t16\n", "\tl32r\ta8, .LCPI0_9\n", "\tl32r\ta8, .Lelse\n",
                     "\tcallx8\tsp\n", "  mov.n a1, a2\n", "\t#NO_APP\n"):
            with self.subTest(text), self.assertRaises(sc.Unknown):
                body(text)
        call = "\tl32r\ta8, .LCPI0_0\n\tcallx8\ta8\n"
        for why, text in {
            "a literal of no function": "\t.literal .LCPI0_0, callee\n",
            "an instruction among data": "\t.data\n\tmov.n\ta1, a2\n",
            "a literal of another form": function("f", [("0_0", "callee-other")], ""),
            "a call of a table": function("f", [("0_0", "table")], call) + "\t.type\ttable,@object\n",
            "another function's literal": function("f", [("0_0", "a")], "") + function("g", [("1_0", "a")], call),
        }.items():
            with self.subTest(why), self.assertRaises(sc.Unknown):
                sc.convert(sc.settle(lines(text)))

    def test_literals_go_into_their_functions_section(self):
        data = "\t.section\t.rodata.x,\"a\",@progbits\n\t.byte\t1\n"
        out = sc.settle(lines(data + function("f", [("0_0", "1")], "\tl32r\ta8, .LCPI0_0\n")))
        self.assertLess(out.index("\t.section\t.text.f,\"ax\",@progbits"), out.index("\t.literal .LCPI0_0, 1"))
        self.assertLess(out.index("\t.literal .LCPI0_0, 1"), out.index("f:"))


# Every kind of reference: calls near and far, one through an argument, a number, a string that is merged, data with
# an address in it, a jump, a `match` with its table, a function pointer, another object's function, memory without
# bytes.
PROGRAM = (
    "\t.file\t\"rust.1-cgu.0\"\n\t.globl\tf\n"
    + function("f", [("0_0", "near"), ("0_1", "4242"), ("0_2", "table"), ("0_3", ".L.str"), ("0_4", "far"), ("0_5", "outside")],
               "\tl32r\ta8, .LCPI0_0\n\tl32r\ta10, .LCPI0_1\n\tcallx8\ta8\n\tbeqz\ta10, .LBB0_2\n"
               "\tl32r\ta11, .LCPI0_2\n\tl32r\ta10, .LCPI0_3\n\tl32r\ta8, .LCPI0_4\n\tcallx8\ta8\n"
               ".LBB0_2:\n\tl32r\ta9, .LCPI0_5\n\tmovi.n\ta10, 7\n\tcallx8\ta9\n\taddi\ta3, a10, 0\n\tmov.n\ta2, a10\n")
    + function("near", [("1_0", "f")], "\tl32r\ta2, .LCPI1_0\n\taddi.n\ta2, a2, 1\n")
    + function("far", [("2_0", "near")], "\tl32r\ta8, .LCPI2_0\n\tcallx8\ta8\n", ".iram1.far")
    + function("pick", [("3_0", ".LJTI3_0")],
               "\tl32r\ta8, .LCPI3_0\n\taddx4\ta8, a2, a8\n\tl32i.n\ta8, a8, 0\n\tjx\ta8\n"
               ".LBB3_1:\n\tmovi.n\ta2, 1\n\tj\t.LBB3_3\n.LBB3_2:\n\tmovi.n\ta2, 2\n.LBB3_3:\n")
    + "\t.section\t.rodata.pick,\"a\",@progbits\n\t.p2align\t2, 0x0\narms:\n.LJTI3_0:\n\t.word\t.LBB3_1\n\t.word\t.LBB3_2\n"
    + function("via", [("4_0", "near"), ("4_1", "f")],
               "\tl32r\ta3, .LCPI4_1\n\tcallx8\ta2\n\tl32r\ta8, .LCPI4_0\n\tcallx8\ta8\n\tcallx8\ta3\n")
    + "\t.section\t.text.bare,\"ax\",@progbits\n\t.p2align\t2\n\tmovi.n\ta3, 1\nbare:\n\tmovi.n\ta2, 6\n\tret\n"
      "\t.section\t.rodata.bare,\"a\",@progbits\n\t.p2align\t2, 0x0\n\t.word\tbare\n"
    + function("unused", [], "\tmovi.n\ta2, 5\n")
    + "\t.type\ttable,@object\n\t.section\t.data.table,\"aw\",@progbits\n\t.p2align\t2, 0x0\ntable:\n"
      "\t.word\t17\n\t.word\tnear\n\t.size\ttable, 8\n"
      "\t.type\tpanic,@object\n\t.section\t.noinit.panic,\"aw\",@nobits\n\t.p2align\t2, 0x0\npanic:\n\t.zero\t16\n\t.size\tpanic, 16\n"
      "\t.type\tzeros,@object\n\t.section\t.bss.zeros,\"aw\",@nobits\n\t.p2align\t2, 0x0\nzeros:\n\t.zero\t32\n\t.size\tzeros, 32\n"
      "\t.type\t.L.str,@object\n\t.section\t.rodata.str1.1,\"aMS\",@progbits,1\n.L.str:\n\t.asciz\t\"text\"\n\t.size\t.L.str, 5\n")
OUTSIDE = (function("outside", [], "\tmovi.n\ta2, 3\n") + "\t.globl\toutside\n"
           + function("other", [("5_0", "f"), ("5_1", "_code_end")], "\tl32r\ta2, .LCPI5_0\n\tl32r\ta3, .LCPI5_1\n") + "\t.globl\tother\n"
           + "\t.data\n\t.p2align\t2\nspare:\n\t.word\t0\n")
SCRIPT = """
ENTRY(f)
SECTIONS {
  _diram_i_start = 0x4200006d;
  .iram 0x40380000 : { *(.iram1.*) }
  .text 0x42000020 : { *(.literal .literal.* .text .text.*) _code_end = ABSOLUTE(.); }
  .rodata 0x3c000020 : { *(.rodata .rodata.*) }
  .data 0x3fc90000 : { *(.data .data.*) }
  .bss 0x3fc91000 (NOLOAD) : { *(.bss .bss.*) }
  .noinit 0x50000000 (NOLOAD) : { *(.noinit .noinit.*) }
}
"""


@unittest.skipUnless(TOOLS, "SHORT_CALLS_TOOLS is not set")
class Compare(unittest.TestCase):
    """The program as LLVM's assembler makes it of the untouched text, linked, against the converted one."""

    @classmethod
    def setUpClass(cls):
        tmp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(tmp.cleanup)
        cls.dir = Path(tmp.name)
        (cls.dir / "ld").write_text(SCRIPT)
        cls.outside = cls.asm("outside", OUTSIDE)
        cls.ref = cls.link(cls.llvm(PROGRAM), "ref.elf")

    @classmethod
    def llvm(cls, text):
        source, obj = cls.dir / "p.ref.s", cls.dir / "p.ref.o"
        idf = sorted(Path(TOOLS).absolute().parents[5].glob("esp-idf/*/components/esp_rom"))[:1]
        clang = sc.llvm_assembler(TOOLS + "gcc", map(str, idf))
        source.write_text("\n".join(sc.for_llvm(lines(text))) + "\n")
        subprocess.run([clang, "--target=xtensa-esp-elf", "-mcpu=esp32s3", *sc.LLVM_OWN, "-c", "-o", obj, source], check=True)
        return obj

    @classmethod
    def asm(cls, name, text, *flags):
        source, obj = cls.dir / f"{name}.s", cls.dir / f"{name}.o"
        source.write_text("\n".join(sc.without_debug(sc.settle(lines(text)))) + "\n")
        subprocess.run([TOOLS + "as", "--no-target-align", *flags, "-o", obj, source], check=True)
        return obj

    @classmethod
    def link(cls, obj, name, script="ld"):
        subprocess.run([TOOLS + "ld", "--emit-relocs", "-T", cls.dir / script, "-o", cls.dir / name, obj, cls.outside], check=True)
        return str(cls.dir / name)

    def image(self, change=lambda text: text):
        """The converted program, `change`d, linked."""
        out, self.count = sc.convert(sc.settle(lines(PROGRAM)))
        text = "\n".join(out) + "\n"
        changed = change(text)
        source, obj = self.dir / "p.short.s", self.dir / "p.short.o"
        source.write_text("\n".join(sc.without_debug(lines(changed))) + "\n")
        subprocess.run([TOOLS + "as", "--no-target-align", "--longcalls", "-o", obj, source], check=True)
        return self.link(obj, "image.elf"), changed != text

    def compare(self, elf, ref=None, objdump=None, **more):
        return sc.compare(objdump or TOOLS + "objdump", ref or self.ref, elf, log=lambda _: None, **more)[0]

    def refused(self, elf, **more):
        with self.assertRaises(sc.Different) as e:
            self.compare(elf, **more)
        return str(e.exception)

    def test_the_converted_program_is_the_same(self):
        elf, _ = self.image()
        self.assertEqual(self.count["short"], 5)
        got = self.compare(elf)
        self.assertEqual((got["functions"], got["calls"], got["different"]), (9, 5, 0))
        # Near calls are short in the image; those out of reach are a load and a callx8 again, as are the two through
        # registers.
        ops = [op for op, *_ in sc.Image(TOOLS + "objdump", elf).insn.values() if "call" in op]
        self.assertEqual(sorted(ops), ["call8"] * 3 + ["callx8"] * 4)

    def test_a_number_of_the_chip_in_the_middle_of_the_code(self):
        (self.dir / "ld2").write_text(SCRIPT.replace("0x4200006d", "0x4200006e"))
        self.compare(self.image()[0])
        self.assertIn("_diram_i_start", self.refused(self.link(self.dir / "p.short.o", "image.elf", "ld2")))

    def test_any_change_is_seen(self):
        panic = PROGRAM[PROGRAM.index("\t.type\tpanic,"):PROGRAM.index("\t.type\tzeros,")]
        table = "\t.type\ttable,@object\n"
        for why, old, new in (
            ("another callee", "call8\tnear", "call8\tother"),
            ("another callee of the same object", "call8\tnear", "call8\tfar"),
            ("a call into a function", "call8\toutside", "call8\toutside+3"),
            ("no call", "\tcall8\toutside\n", ""),
            ("an operand", "movi.n\ta10, 7", "movi.n\ta10, 8"),
            ("a register", "mov.n\ta2, a10", "mov.n\ta2, a11"),
            ("an instruction more", "movi.n\ta10, 7", "movi.n\ta10, 7\n\tmovi.n\ta12, 7"),
            ("a number", ", 4242", ", 4243"),
            ("a number that is an address", ".LCPI0_1, 4242", ".LCPI0_1, table"),
            ("an address", ".LCPI0_2, table", ".LCPI0_2, table+4"),
            ("a string", '"text"', '"test"'),
            ("a word of data", ".word\t17", ".word\t18"),
            ("an address in data", ".word\tnear", ".word\tfar"),
            ("a match's arm", ".word\t.LBB3_2", ".word\t.LBB3_1"),
            ("a match's jump", "\tj\t.LBB3_3", "\tj\t.LBB3_2"),
            ("bytes no jump ends", "\tmovi.n\ta2, 1\n", "\tmovi.n\ta2, 1\n" + "\t.byte\t0\n" * 3),
            ("other bytes behind a jump", "\tj\t.LBB3_3\n", "\tj\t.LBB3_3\n\t.byte\t1\n"),
            ("a jump's target", "\tbeqz\ta10, .LBB0_2", "\tbeqz\ta10, .Lnew"),
            # Between the load and the call another function runs, and may have changed the register.
            ("a load kept over a call", "\tcallx8\ta2\n\tcall8\tnear\n",
             "\t.literal .Lover, near\n\tl32r\ta8, .Lover\n\tcallx8\ta2\n\tcallx8\ta8\n"),
            ("a function less", UNUSED, ""),
            ("a function more", table, function("more", [], "") + table),
            ("a local function of another object's name", table, function("outside", [], "\tmovi.n\ta2, 3\n") + table),
            ("a label at another instruction", "\tmovi.n\ta3, 1\nbare:\n\tmovi.n\ta2, 6\n", "\tmovi.n\ta3, 1\n\tmovi.n\ta2, 6\nbare:\n"),
            ("another instruction behind a label", "\tmovi.n\ta2, 6\n", "\tmovi.n\ta2, 7\n"),
            ("another binding", "\t.globl\tf\n", "\t.weak\tf\n"),
            ("less memory without bytes", "\t.zero\t32\n\t.size\tzeros, 32", "\t.zero\t28\n\t.size\tzeros, 28"),
            ("a smaller variable in the same memory", ".size\tzeros, 32", ".size\tzeros, 28"),
            ("a variable that is not retained any more", panic, panic.replace(".noinit.", ".bss.")),
            ("another alignment", ".noinit.panic,\"aw\",@nobits\n\t.p2align\t2", ".noinit.panic,\"aw\",@nobits\n\t.p2align\t4"),
        ):
            with self.subTest(why):
                def change(text):
                    text = old.sub(new, text) if hasattr(old, "sub") else text.replace(old, new)
                    return text.replace("\tmovi.n\ta10, 7\n", "\tmovi.n\ta10, 7\n.Lnew:\n") if ".Lnew" in new else text
                elf, changed = self.image(change)
                self.assertTrue(changed)
                self.refused(elf)

    def test_another_run_of_the_compiler_may_differ_in_functions_only(self):
        elf, _ = self.image()
        other = self.link(self.llvm(PROGRAM.replace("movi.n\ta10, 7", "movi.n\ta10, 8")), "other.elf")
        self.assertEqual(self.compare(elf, ref=other, twin=False)["compiled otherwise"], 1)
        other = self.link(self.llvm(PROGRAM.replace(".word\t17", ".word\t18")), "other.elf")
        self.refused(elf, ref=other, twin=False)

    def test_zeros_behind_a_jump_are_the_linkers_fill(self):
        gaps = self.compare(self.image()[0])["gaps"]
        for n in (1, 2, 3):
            for jump in ("\tj\t.LBB3_3\n", "\tjx\ta8\n"):
                with self.subTest(n=n, jump=jump):
                    elf, changed = self.image(lambda text: text.replace(jump, jump + "\t.byte\t0\n" * n))
                    self.assertTrue(changed)
                    self.assertEqual(self.compare(elf)["gaps"], gaps + 1)

    def test_code_behind_fill_is_read_from_its_label(self):
        # Behind the jump come zeros. Read from the first as from the second of two, the bytes behind them are other
        # instructions and then `bge a9, a0` to the second, as in ESP-IDF's tcp_connect: only the real jump counts.
        more = function("askew", [], "\tj\t.LBB9_2\n.LBB9_1:\n\tl8ui\ta2, a3, 2\n\tl8ui\ta2, a3, 8\n\tl32i.n\ta2, a9, 0\n\tl8ui\ta2, a7, 169\n\tl8ui\ta15, a3, 0\n.LBB9_2:\n\tbeqz\ta2, .LBB9_1\n")
        ref = self.link(self.llvm(PROGRAM + more), "ref2.elf")
        for n in (0, 1, 2, 3):
            with self.subTest(n):
                elf, _ = self.image(lambda text: text + more.replace("9_2\n.LBB9_1", "9_2\n" + "\t.byte\t0\n" * n + ".LBB9_1"))
                self.compare(elf, ref=ref)

    def test_code_nothing_goes_to_is_read_too(self):
        more = function("dead", [], "\tretw.n\n\tmovi.n\ta2, 5\n")
        ref = self.link(self.llvm(PROGRAM + more), "ref2.elf")
        self.compare(self.image(lambda text: text + more)[0], ref=ref)
        self.refused(self.image(lambda text: text + more.replace("a2, 5", "a2, 6"))[0], ref=ref)
        # Zeros before it would not be the linker's fill.
        self.assertIn("no jump behind", self.refused(self.image(lambda text: text + more.replace("retw.n\n\tmovi", "retw.n\n\t.byte\t0\n\tmovi"))[0], ref=ref))

    def patched(self, path, symbol, offset, change, name):
        e = sc.Elf(path)
        s = next(s for s in e.symbols if s.name == symbol and s.section)
        at = e.sections[s.section]["offset"] + s.value - e.sections[s.section]["addr"] + offset
        data = bytearray(e.data)
        new = change(data[at:at + 4])
        data[at:at + len(new)] = new
        (self.dir / name).write_bytes(data)
        return str(self.dir / name)

    def test_where_the_program_starts(self):
        elf, _ = self.image()
        data = bytearray(Path(elf).read_bytes())
        data[24:28] = (int.from_bytes(data[24:28], "little") + 3).to_bytes(4, "little")
        Path(elf).write_bytes(data)
        self.assertIn("starts at", self.refused(elf))

    def test_the_place_of_a_section(self):
        self.image()
        for why, at in (("other memory", "0x3c800000"), ("no memory", "0x3fd00000")):
            with self.subTest(why):
                (self.dir / "ld2").write_text(SCRIPT.replace(".bss 0x3fc91000", ".bss " + at))
                self.assertIn(".bss: at", self.refused(self.link(self.dir / "p.short.o", "image.elf", "ld2")))
        self.assertEqual([sc.memory({"addr": a, "size": 4, "align": 4}) for a in (0x3FC90000, 0x3FC90002, 0x3FCFFFFE)], ["DRAM", None, None])

    def test_two_sections_of_one_name(self):
        elf, _ = self.image()
        e = sc.Elf(elf)
        names = {s["name"]: e.table + 40 * s["index"] for s in e.sections}
        data = bytearray(e.data)
        data[names[".noinit"]:names[".noinit"] + 4] = data[names[".bss"]:names[".bss"] + 4]
        Path(elf).write_bytes(data)
        self.assertIn("two sections", self.refused(elf))

    def test_the_word_of_an_absolute_symbol(self):
        elf, _ = self.image()
        i = sc.Image(TOOLS + "objdump", elf)
        at = next(a for a, w in i.words.items() if w == ("_code_end", 0))
        s, data = i.section_of(at), bytearray(i.elf.data)
        data[s["offset"] + at - s["addr"]] ^= 4
        Path(elf).write_bytes(data)
        self.assertIn("is not _code_end", self.refused(elf))

    def test_addresses_in_a_function_that_is_compiled_otherwise(self):
        elf, _ = self.image()

        def other(*changes):
            text = PROGRAM
            for a, b in changes:
                self.assertIn(a, text)
                text = text.replace(a, b)
            return self.link(self.llvm(text), "other.elf")

        more = ("\tmovi.n\ta2, 1\n", "\tmovi.n\ta2, 1\n\tmovi.n\ta3, 1\n")
        self.assertEqual(self.compare(elf, ref=other(more), twin=False)["compiled otherwise"], 1)  # its jump table is
        near = ("\taddi.n\ta2, a2, 1\n", "\taddi.n\ta2, a2, 2\n")
        self.assertEqual(self.compare(elf, ref=other(near), twin=False)["compiled otherwise"], 1)
        self.assertIn("another address", self.refused(elf, ref=other(near, (".word\tnear", ".word\tnear+3")), twin=False))
        self.assertIn("another address", self.refused(elf, ref=other(more, (".word\t.LBB3_1", ".word\tpick")), twin=False))

    def test_a_number_that_looks_like_the_address_of_a_call(self):
        # A number in both images equals the address of a long call's `callx8` in one of them: no difference.
        elf, _ = self.image()
        i = sc.Image(TOOLS + "objdump", elf)
        first, size = next(p for f, p in i.functions.items() if f[2] == "f")
        call = next(a for a in range(first, first + size) if a in i.insn and i.insn[a][0] == "callx8")
        put = lambda _: call.to_bytes(4, "little")
        got = self.compare(self.patched(elf, "spare", 0, put, "a.elf"), ref=self.patched(self.ref, "spare", 0, put, "b.elf"))
        self.assertEqual(got["different"], 0)
        self.refused(self.patched(elf, "arms", 0, put, "a.elf"))

    def test_a_changed_byte_of_the_image_is_seen(self):
        elf, _ = self.image()
        for symbol, at in (("f", 4), ("near", 4), ("far", 4), ("table", 0), ("outside", 3)):
            with self.subTest(symbol):
                self.refused(self.patched(elf, symbol, at, lambda b: bytes([b[0] ^ 0x10]), "a.elf"))

    def test_a_bit_that_means_nothing_is_seen(self):
        elf, _ = self.image()
        i = sc.Image(TOOLS + "objdump", elf)
        first, size = next(p for f, p in i.functions.items() if f[2] == "near")
        self.assertEqual(i.insn[first + size - 2][0], "retw.n")
        self.refused(self.patched(elf, "near", size - 1, lambda b: bytes([b[0] ^ 4]), "a.elf"))
        # Also where the reference has the short form of the instruction.
        elf, _ = self.image(lambda text: text.replace("\tretw.n", "\t_retw"))
        self.compare(elf)
        size = next(p[1] for f, p in sc.Image(TOOLS + "objdump", elf).functions.items() if f[2] == "near")
        self.assertIn("retw", self.refused(self.patched(elf, "near", size - 2, lambda b: bytes([b[0] ^ 2]), "a.elf")))

    def test_what_cannot_be_read_is_refused(self):
        elf, _ = self.image()
        fake = self.dir / "objdump.py"
        for why, keep in (("nothing", "[]"), ("no line for an instruction", "[x for x in l if 'movi.n' not in x]"),
                          ("a line of another form", "[x.replace('\\tmovi.n', ' movi.n') for x in l]")):
            with self.subTest(why):
                fake.write_text(f"#!/usr/bin/env python3\nimport subprocess, sys\nl = subprocess.run([{TOOLS + 'objdump'!r}, *sys.argv[1:]], "
                                f"capture_output=True, text=True).stdout.split('\\n')\nprint('\\n'.join({keep}))\n")
                fake.chmod(0o755)
                self.assertIn("no instruction at", self.refused(elf, objdump=str(fake)))


UNUSED = re.compile(r"\t\.section\t\.text\.unused,.*?\t\.size\tunused[^\n]*\n", re.S)


class Clang(unittest.TestCase):
    def test_the_version_of_the_linked_esp_idf(self):
        with tempfile.TemporaryDirectory() as tmp:
            tools, args = Path(tmp) / "tools", []
            for idf, clang in (("v1", "esp-18"), ("v2", "esp-19")):
                (tools / "esp-clang" / clang / "esp-clang/bin").mkdir(parents=True)
                (tools / "esp-clang" / clang / "esp-clang/bin/clang").touch()
                (Path(tmp) / idf / "tools").mkdir(parents=True)
                (Path(tmp) / idf / "tools/tools.json").write_text(json.dumps({"tools": [
                    {"name": "esp-clang", "versions": [{"name": clang, "status": "recommended"}, {"name": "esp-17", "status": "deprecated"}]}]}))
                args.append(f"-L{tmp}/{idf}/components/esp_rom/ld")
            gcc = str(tools / "xtensa-esp-elf/14/xtensa-esp-elf/bin/xtensa-esp32s3-elf-gcc")
            self.assertIn("/esp-19/", sc.llvm_assembler(gcc, ["-o", args[1], "esp-idf/a/liba.a"]))
            for bad in (args, []):
                with self.assertRaises(sc.Unknown):
                    sc.llvm_assembler(gcc, bad)
            shutil.rmtree(tools / "esp-clang/esp-19")
            with self.assertRaises(sc.Unknown):
                sc.llvm_assembler(gcc, args[1:])


class Fingerprint(unittest.TestCase):
    def test_every_tool_and_switch_links_again(self):
        names = ("short_calls.py", "short-calls-ldproxy", "cargo-4mb.sh")
        with tempfile.TemporaryDirectory() as tmp:
            for n in names:
                shutil.copy(Path(sc.__file__).parent / n, tmp)
            env = {k: v for k, v in os.environ.items() if not k.startswith("ZRH_SHORT_CALLS")}

            def mark(**more):
                return subprocess.run(["python3", os.path.join(tmp, names[0]), "hash"], env={**env, **more}, check=True,
                                      capture_output=True, text=True).stdout

            seen = {mark(), mark(ZRH_SHORT_CALLS_DEBUG="0"), mark(ZRH_SHORT_CALLS_KEEP="1")}
            for n in names:
                with open(os.path.join(tmp, n), "a") as f:
                    f.write("# changed\n")
                seen.add(mark())
            self.assertEqual(len(seen), 6)


def unit(k):
    """A crate as in LLVM's assembly: a function with another one inlined, lines from file `k`."""
    code = (f"\t.section\t.text.{k},\"ax\",@progbits\n\t.p2align\t2\n\t.type\touter{k},@function\nouter{k}:\n.Lbegin{k}:\n"
            f"\t.loc\t{k} 10 0\n\tentry\ta1, 32\n.Lin{k}:\n\t.loc\t{k} 20 0\n\tmovi.n\ta2, {k}\n.Lout{k}:\n"
            f"\t.loc\t{k} 11 0\n\tretw.n\n.Lend{k}:\n\t.size\touter{k}, .Lend{k}-outer{k}\n")
    ranges = f"\t.section\t.debug_ranges,\"\",@progbits\n.Lranges{k}:\n\t.word\t.Lbegin{k}\n\t.word\t.Lend{k}\n\t.word\t0\n\t.word\t0\n"
    info = (f"\t.section\t.debug_info,\"\",@progbits\n\t.word\t.Lunit_end{k}-.Lunit{k}\n.Lunit{k}:\n\t.2byte\t4\n\t.word\t.Labbrev\n\t.byte\t4\n"
            f"\t.byte\t1\n\t.word\t.Lline_table_start0\n\t.word\t0\n\t.word\t.Lranges{k}\n"
            f"\t.byte\t2\n\t.word\t.Lbegin{k}\n\t.word\t.Lend{k}-.Lbegin{k}\n\t.asciz\t\"outer{k}\"\n"
            f"\t.byte\t3\n\t.word\t.Lin{k}\n\t.word\t.Lout{k}-.Lin{k}\n\t.asciz\t\"inner{k}\"\n\t.byte\t{k}\n\t.byte\t12\n"
            f"\t.byte\t0\n\t.byte\t0\n.Lunit_end{k}:\n")
    return code + ranges + info


ABBREV = ("\t.section\t.debug_abbrev,\"\",@progbits\n.Labbrev:\n"
          + "".join(f"\t.byte\t{b}\n" for b in (1, 0x11, 1, 0x10, 0x17, 0x11, 1, 0x55, 0x17, 0, 0,  # unit
                                                2, 0x2E, 1, 0x11, 1, 0x12, 6, 0x6E, 8, 0, 0,  # function
                                                3, 0x1D, 0, 0x11, 1, 0x12, 6, 0x6E, 8, 0x58, 0xB, 0x59, 0xB, 0, 0, 0))  # inlined
          + "\t.section\t.debug_line,\"\",@progbits\n.Lline_table_start0:\n")


@unittest.skipUnless(TOOLS, "SHORT_CALLS_TOOLS is not set")
class Lines(unittest.TestCase):
    def test_addr2line_finds_the_inlined_functions_of_every_crate(self):
        with tempfile.TemporaryDirectory() as tmp:
            source, obj, elf = (os.path.join(tmp, n) for n in ("a.s", "a.o", "a.elf"))
            Path(source).write_text("\t.file\t0 \".\" \"rust\"\n\t.file\t1 \".\" \"one.rs\"\n\t.file\t2 \".\" \"two.rs\"\n" + unit(1) + unit(2) + ABBREV)
            subprocess.run([TOOLS + "as", "--no-target-align", "--longcalls", "--gdwarf-5", "-o", obj, source], check=True)

            def frames():
                subprocess.run([TOOLS + "ld", "--emit-relocs", "-e", "0", "-Ttext", "0x42000000", "-o", elf, obj], check=True)
                at = {s.name: s.value for s in sc.Elf(elf).symbols if s.kind == sc.FUNC}
                out = subprocess.run([TOOLS + "addr2line", "-i", "-f", "-e", elf, hex(at["outer1"] + 3), hex(at["outer2"] + 3)],
                                     check=True, capture_output=True, text=True).stdout
                return out.split()

            both = ["inner1", "./one.rs:20", "outer1", "./one.rs:12", "inner2", "./two.rs:20", "outer2", "./two.rs:12"]
            self.assertNotEqual(frames(), both)  # what one table for all does
            sc.split_lines(obj)
            self.assertEqual(frames(), both)

    def test_with_and_without_debug_information(self):
        with tempfile.TemporaryDirectory() as tmp:
            text, obj = os.path.join(tmp, "a.s"), os.path.join(tmp, "a.o")

            def sections(source, debug, abbrev=ABBREV):
                lines = ("\t.file\t1 \".\" \"one.rs\"\n" + source + abbrev).rstrip("\n").split("\n")
                sc.assemble(TOOLS + "as", lines, text, obj, debug)
                return {s["name"]: s["bytes"] for s in sc.Elf(obj).sections}

            full, bare = sections(unit(1), True), sections(unit(1), False)
            self.assertIn(".debug_line", full)
            self.assertFalse([n for n in bare if "debug" in n])
            self.assertEqual(full[".text.1"], bare[".text.1"])
            # A unit in one piece has no ranges; one that names them has to have them.
            one = unit(1).replace("\t.word\t0\n\t.word\t.Lranges1\n", "\t.word\t.Lbegin1\n\t.word\t0\n")
            one = one[:one.index("\t.section\t.debug_ranges")] + one[one.index("\t.section\t.debug_info"):]
            with self.assertRaisesRegex(sc.Unknown, "no .debug_ranges"):
                sections(one, True)
            form = "".join(f"\t.byte\t{b}\n" for b in (0x55, 0x17))
            whole = one.replace("\t.word\t.Lbegin1\n\t.word\t0\n\t.byte", "\t.word\t.Lbegin1\n\t.byte")
            self.assertIn(".debug_line", sections(whole, True, ABBREV.replace(form, "", 1)))


if __name__ == "__main__":
    unittest.main()
