#!/usr/bin/env python3
"""Direct calls in Rust's Xtensa code (docs/short-calls.md).

LLVM calls every function through a register: `l32r a8, <address>` and
`callx8 a8`, 6 bytes and a literal of 4, where `call8 function` has 3 and
reaches 512 KiB. GNU as and ld make the short form of it for the C code of
ESP-IDF, but only from the assembly text `call8 function`. So the image's
Rust code goes through GNU as here instead of LLVM's own assembler:

`convert` rewrites one pattern in LLVM's assembly and nothing else:

    l32r aN, .LCPIx_y      # a literal that is a function's address
    ...                    # no label, no jump or call, aN not mentioned
    callx8 aN              # N is 8 or 9

to `call8 function`. The load goes, and its literal when nothing else
reads it. Nobody can read the register's value after it: the callee has the
caller's a8 and a9 as its a0 and a1, the call writes the return address
into a0 and the callee's `entry` its stack pointer into a1 (a10 to a15 are
the callee's arguments: calls through them stay). A line, directive, instruction or
literal it does not know ends the build (`Unknown`).

`compare` shows that the linked image is the same program as the image that
the same linker makes of rustc's text, untouched, by LLVM's own assembler:
the same sections and symbols, every function (ESP-IDF's too) instruction by
instruction, with what each address means, and all data. Any difference
ends the build. rustc's own object is no twin: rustc makes the text from a
copy of the module, and LLVM compiles some functions of the two otherwise.
The image of it has to agree in everything else.

`link` (tools/short-calls-ldproxy, the linker of the images that use this) does
all of it and calls ldproxy.
"""

import bisect
import collections
import hashlib
import json
import os
import re
import shutil
import struct
import subprocess
import sys

# --- convert ---------------------------------------------------------------

DIRECTIVES = set("""
.text .data .bss .section .p2align .type .size .global .globl .weak .hidden .local .comm .set .ident
.word .long .quad .byte .short .2byte .4byte .8byte .space .zero .ascii .asciz .string
.file .loc .literal .literal_position
""".split())
DATA = tuple(f"\t{d}\t" for d in (".byte", ".word", ".2byte", ".ascii", ".asciz", ".quad"))
# GNU as has none of these for Xtensa; they make no code. (`.debug_frame`: a debugger finds the caller by the
# register windows, as in ESP-IDF's own code.)
DROPPED = {".cfi_sections", ".cfi_startproc", ".cfi_endproc", ".cfi_def_cfa_offset", ".addrsig", ".addrsig_sym"}

# Instructions that go on to the next one and touch no register but those they name.
PLAIN = set("""
abs add add.n addi addi.n addmi addx2 addx4 addx8 and extui l16si l16ui l32i l32i.n l8ui l32r max maxu memw min minu
mov.n moveqz movgez movi movi.n movltz movnez mul16s mul16u mull mulsh muluh neg nop nop.n nsa nsau or quos quou
rems remu s16i s32i s32i.n s8i sext clamps sll slli _slli sra srai srl srli src ssa8l ssai ssl ssr sub subx2 subx4 subx8 xor
add.s sub.s mul.s madd.s msub.s neg.s abs.s mov.s wfr rfr lsi ssi lsx ssx float.s ufloat.s trunc.s utrunc.s round.s floor.s ceil.s
const.s oeq.s ole.s olt.s ueq.s ule.s ult.s un.s movf.s movt.s moveqz.s movnez.s movltz.s movgez.s
""".split())
# Those that do not: they end the pattern.
JUMPS = set("""
j jx ret ret.n retw retw.n entry ill ill.n break break.n syscall simcall waiti
beq beqi beqz beqz.n bge bgei bgeu bgeui bgez blt blti bltu bltui bltz bne bnei bnez bnez.n
ball bnall bany bnone bbc bbci bbs bbsi bf bt loop loopnez loopgtz
call0 call4 call8 call12 callx0 callx4 callx8 callx12
""".split())

NAME = r'(?:"[^"\n]+"|[A-Za-z_.$][\w.$]*)'
LABEL = re.compile(rf"({NAME}):$")
LITERAL = re.compile(rf"\t\.literal (\.LCPI\d+_\d+), (?:({NAME})([+-]\d+)?|-?\d+)$")
INSN = re.compile(r"\t([_a-z][a-z0-9_.]*)(?:\t([^\t#]*))?$")
L32R = re.compile(r"a(\d+), (\.LCPI\d+_\d+)$")
POOL = re.compile(r"\.LCPI\d+_\d+")
TYPE = re.compile(rf"\t\.type\t({NAME}),@(\w+)$")
REG = re.compile(r"\ba(\d+)\b")
# Labels of debug information: no jump goes to them.
DEBUG_LABEL = re.compile(r"\.(?:Ltmp|Lfunc_begin|Lfunc_end)\d+$")


# The registers a call overwrites before the callee can read them.
DEAD = ("8", "9")


class Unknown(Exception):
    """Something this script has no rule for."""


def settle(lines):
    """Each function's literals behind the line that opens its section. LLVM writes them before it, for its own
    assembler; GNU as puts a literal beside the section that is open."""
    out, group, names, function = [], [], set(), None
    for n, l in enumerate(lines):
        if l == "\t.literal_position":
            if group:
                raise Unknown(f"line {n + 1}: literals of no function before it")
            group, names, function = [l], set(), None
        elif l.startswith("\t.literal "):
            m = LITERAL.match(l)
            if not m or not group:
                raise Unknown(f"line {n + 1}: literal {l.strip()[:120]!r}")
            group.append(l)
            names.add(m[1])
        else:
            if l.startswith("\t.type\t"):
                m = TYPE.match(l)
                if m and m[2] == "function":
                    out += group
                    group, function = [], m[1]
            elif ".LCPI" in l:
                for x in POOL.findall(l):
                    if x not in names or function is None:
                        raise Unknown(f"line {n + 1}: literal {x} of another function")
            elif function and l.startswith("\t.size\t" + function + ","):
                names, function = set(), None
            out.append(l)
    if group:
        raise Unknown("literals of no function at the end")
    return out


def for_llvm(lines):
    """rustc's text for LLVM's own assembler, the reference: each line as it is and where it is, without debug
    information; only the section of a function is opened before its literals already (see `settle`, which this
    does not use, as it is one of the things the comparison checks)."""
    out, opens, function = [], None, False
    for l in reversed(list(without_debug(lines))):
        if l.startswith("\t.type\t"):
            function = l.endswith(",@function")
        elif function and l.startswith("\t.section\t"):
            opens, function = l, False
        out.append(l)
        if l == "\t.literal_position":
            out.append(opens)
    return out[::-1]


def convert(lines):
    """The assembly (lines without their ends) with short calls: (lines, counts)."""
    literal, uses, types = {}, collections.Counter(), {}
    for n, l in enumerate(lines):
        if l.startswith("\t.literal "):
            m = LITERAL.match(l)
            if not m or m[1] in literal:
                raise Unknown(f"line {n + 1}: literal {l.strip()[:120]!r}")
            # A plain name only: a number or a place inside something is no function.
            literal[m[1]] = m[2] if m[2] and not m[3] else None
        elif ".LCPI" in l:
            uses.update(POOL.findall(l))
        elif l.startswith("\t.type\t"):
            m = TYPE.match(l)
            if not m:
                raise Unknown(f"line {n + 1}: {l.strip()[:120]!r}")
            types[m[1]] = m[2]
    for x in uses:
        if x not in literal:
            raise Unknown(f"literal {x} is used and not defined")

    out, count = [], collections.Counter()
    called = set()  # literals of loads that went
    loaded = {}  # register -> (index in out of its l32r, literal)
    code = inline = False
    for n, l in enumerate(lines):
        if l.startswith(DATA) and not inline:  # nine lines of ten
            loaded = {}
            out.append(l)
            continue
        t = l.strip()
        where = f"line {n + 1}: "
        if t in ("#APP", "#NO_APP"):  # inline assembly: not looked at, and it ends the pattern
            if inline == (t == "#APP"):
                raise Unknown(where + t)
            inline, loaded = not inline, {}
        elif inline or not t:
            pass
        elif m := LABEL.match(l):
            if not DEBUG_LABEL.match(m[1]):
                loaded = {}
        elif t.startswith("."):
            d = t.split(None, 1)[0]
            if d in DROPPED:
                continue
            if d not in DIRECTIVES:
                raise Unknown(where + f"directive {d}")
            if d not in (".loc", ".file"):
                loaded = {}
            if d in (".text", ".data", ".bss", ".section"):
                code = t.removeprefix(".section").lstrip(' \t"').startswith((".text", ".iram"))
        elif m := INSN.match(l):
            op, args = m[1], m[2] or ""
            if not code:
                raise Unknown(where + f"{op} outside of a code section")
            if op == "l32r":
                a = L32R.match(args)
                if not a:
                    raise Unknown(where + f"l32r {args}")
                loaded[a[1]] = (len(out), a[2])
            elif op == "callx8":
                a = re.fullmatch(r"a(\d+)", args)
                if not a:
                    raise Unknown(where + f"callx8 {args}")
                at, lit = loaded.get(a[1], (None, None))
                f = literal[lit] if lit else None
                if f and a[1] in DEAD:
                    if types.get(f, "function") != "function":
                        raise Unknown(where + f"a call of {f}, which is no function")
                    out[at] = None
                    uses[lit] -= 1
                    called.add(lit)
                    l = f"\tcall8\t{f}"
                    count["short"] += 1
                else:
                    count["left"] += 1
                loaded = {}
            elif op in JUMPS:
                loaded = {}
            elif op in PLAIN:
                for r in REG.findall(args):
                    loaded.pop(r, None)
            else:
                raise Unknown(where + f"instruction {op}")
        else:
            raise Unknown(where + repr(l[:120]))
        out.append(l)
    gone = {x for x in called if not uses[x]}
    kept = [l for l in out if l is not None and not (l.startswith("\t.literal ") and LITERAL.match(l)[1] in gone)]
    count["literals"] = len(gone)
    return kept, count


def without_debug(lines):
    """The assembly without debug information and what GNU as does not know: the same code."""
    skip, inline = False, False
    for l in lines:
        if l.startswith(("\t.section\t", "\t.text", "\t.data", "\t.bss")):
            skip = l.startswith("\t.section\t.debug_")
        if skip or l.startswith(("\t.loc\t", "\t.file\t")) or l.strip().split(None, 1)[:1] and l.strip().split(None, 1)[0] in DROPPED:
            continue
        yield l


# --- compare ---------------------------------------------------------------


class Different(Exception):
    """The image is not the same program."""


R_32 = 1
FUNC, SECTION, FILE = 2, 3, 4
LOCAL, ABSOLUTE, NOBITS = 0, 0xFFF1, 8
EXEC, ALLOC = 4, 2


class Elf:
    """A little-endian ELF32: sections, symbols, relocations."""

    def __init__(self, path):
        with open(path, "rb") as f:
            self.path, self.data = path, f.read()
        d = self.data
        if d[:6] != b"\x7fELF\x01\x01":
            raise Different(f"{path}: no ELF32")
        off, size, n, names = struct.unpack_from("<I", d, 32)[0], *struct.unpack_from("<HHH", d, 46)
        self.entry = struct.unpack_from("<I", d, 24)[0]
        self.linked = struct.unpack_from("<H", d, 16)[0] == 2
        self.sections, self.table = [], off  # the section headers' place in the file
        for i in range(n):
            f = struct.unpack_from("<10I", d, off + i * size)
            self.sections.append(dict(zip("name type flags addr offset size link info align entsize".split(), f), index=i))
        strings = self.sections[names]["offset"]
        for s in self.sections:
            s["name"] = self.string(strings + s["name"])
            s["bytes"] = d[s["offset"]:s["offset"] + s["size"]] if s["type"] != NOBITS else b""
            if s["type"] not in (0, NOBITS) and len(s["bytes"]) != s["size"]:
                raise Different(f"{path}: {s['name']} is cut off")
        self.symbols = []
        for s in self.sections:
            if s["type"] == 2:
                strings = self.sections[s["link"]]["offset"]
                for i in range(0, s["size"], 16):
                    name, value, sz, info, other, sec = struct.unpack_from("<IIIBBH", d, s["offset"] + i)
                    self.symbols.append(Symbol(self.string(strings + name), value, sz, info & 15, sec, info >> 4, other & 3))
        self.rela = collections.defaultdict(list)  # section -> its relocation sections
        for s in self.sections:
            if s["type"] == 4:
                self.rela[s["info"]].append(s)

    def string(self, at):
        return self.data[at:self.data.index(b"\0", at)].decode()

    def relocations(self, index):
        """(offset, type, symbol, addend) of the relocations against section `index`; in a linked image `offset` is an
        address. In an object a word's addend is in the word as well: the linker adds both."""
        content = self.sections[index]["bytes"]
        for s in self.rela[index]:
            for i in range(0, s["size"], 12):
                at, info, add = struct.unpack_from("<IIi", self.data, s["offset"] + i)
                if info & 255 == R_32 and not self.linked:
                    add += struct.unpack_from("<I", content, at)[0]
                yield at, info & 255, self.symbols[info >> 8], add


Symbol = collections.namedtuple("Symbol", "name value size kind section bind visibility")

LINE = re.compile(r"^\s*([0-9a-f]+):\t([0-9a-f]+)\s+\t(\S+)(?:\s+(.*))?$")
# Between two pieces: behind it objdump is in step again, wherever it was before.
SPACE = b"\x3d\xf0" * 3
# No operation, to fill 0 to 3 bytes (modulo 4) between two pieces of code.
FILL = (b"", b"\x3d\xf0\xf0\x20\x00", b"\x3d\xf0", b"\xf0\x20\x00")
# Instructions whose last operand is an address in the code or a literal's.
JUMP = {"j", "call0", "call4", "call8", "call12", "loop", "loopnez", "loopgtz"} | \
    {o for o in JUMPS if o.startswith("b") and not o.startswith("break")}
TARGET = JUMP | {"l32r"}

# What the linker leaves of a load it removed when it has to keep the place of the next label: this, which does
# nothing, or zeros (`Image.without_fill`) behind an instruction that never goes on.
NOTHING = ("or", ["a1", "a1", "a1"])
ENDS = {"j", "jx", "ret", "retw"}

# Address space the linker script leaves free for the code in flash and IRAM: it holds nothing, and its size is the
# code's.
RESERVED = {".flash_rodata_dummy", ".ext_ram.dummy", ".dram0.dummy", ".iram0.text_end"}
# Numbers of the chip's memory map that the linker script names: they may lie in the middle of the code.
CHIP = {"_diram_i_start"}
# The ESP32-S3's memory, as far as a section can lie in it.
MEMORY = {"IRAM": (0x40370000, 0x403E0000), "DRAM": (0x3FC88000, 0x3FD00000), "flash code": (0x42000000, 0x44000000),
          "flash data": (0x3C000000, 0x3E000000), "RTC slow": (0x50000000, 0x50002000), "RTC fast": (0x600FE000, 0x60100000)}


def memory(s):
    """The kind of memory a section lies in, whole and aligned; else None."""
    a, b = s["addr"], s["addr"] + s["size"]
    return next((k for k, (x, y) in MEMORY.items() if x <= a and b <= y and a % max(s["align"], 1) == 0), None)


def norm(op, args):
    """An instruction in one form: the assembler and the linker choose between those of 2 and 3 bytes, and
    objdump between names."""
    op = op.lstrip("_")
    op = op[:-2] if op.endswith(".n") else op
    if op == "mov" or op in ("addi", "addmi") and args[2] == "0":
        op, args = "or", [args[0], args[1], args[1]]
    return op, args


class Image:
    """A linked image: its functions' instructions and its data, with what every address in them means. It is linked
    with --emit-relocs: the relocations say which words are addresses."""

    def __init__(self, objdump, path):
        self.elf = e = Elf(path)
        self.objdump, self.name = objdump, os.path.basename(path)
        self.sections = {s["name"]: s for s in e.sections if s["flags"] & ALLOC}
        if len(self.sections) != sum(1 for s in e.sections if s["flags"] & ALLOC):
            raise Different(f"{self.name}: two sections of one name")
        self.code = {s["index"] for s in self.sections.values() if s["flags"] & EXEC and s["size"]}
        self.placed = sorted((s["addr"], s["addr"] + s["size"], s) for s in self.sections.values() if s["size"] and s["name"] not in RESERVED)
        # The words that are addresses; of an absolute symbol (the linker script's marks, functions in ROM): which.
        self.words = {}
        for s in self.sections.values():
            for at, kind, sym, add in e.relocations(s["index"]):
                if kind == R_32:
                    self.words[at] = (sym.name, add) if sym.section == ABSOLUTE else None
                    if self.words[at] and self.word(at) != sym.value + add & 0xFFFFFFFF:
                        raise Different(f"{self.name}: the word at {at:x} is not {sym.name}{add:+}")
        if not self.code or not all(e.rela[i] for i in self.code):
            raise Different(f"{self.name}: no code or no relocations of it (--emit-relocs)")

        # A symbol's identity: its binding, a local one's file, its name and kind; equal ones in their order.
        self.symbols, file = collections.defaultdict(list), None
        for s in e.symbols:
            if s.kind == FILE:
                # Rust's: the object's own name in rustc's (it names none), the module's in GNU as's.
                file = "rust" if s.name.endswith((".long.o", ".ref.o", ".short.o", "-cgu.0")) else s.name
            elif s.kind != SECTION and s.section and s.name and not s.name.startswith(".L"):
                self.symbols[s.bind, file if s.bind == LOCAL else None, s.name, s.kind].append(s)
        self.functions, self.names = {}, collections.defaultdict(set)
        for key, group in self.symbols.items():
            group.sort(key=lambda s: (s.section, s.value))
            for n, s in enumerate(group):
                if s.section in self.code:
                    self.names[s.value].add((*key, n))
                    if s.kind == FUNC and s.size:
                        self.functions[(*key, n)] = (s.value, s.size)
        self.decode()
        self.streams, self.at, self.gaps = {}, collections.defaultdict(set), 0
        for piece in sorted(set(self.functions.values())):
            self.streams[piece] = self.stream(*piece)
        for f, piece in self.functions.items():
            for at, n in self.streams[piece][1].items():
                self.at[at].add((f, n))

    def section_of(self, addr):
        i = bisect.bisect_right(self.placed, addr, key=lambda p: p[0]) - 1
        return self.placed[i][2] if i >= 0 and addr < self.placed[i][1] else None

    def address(self, at):
        """The word at `at`, which is an address, as a value: the place it names, or an absolute symbol and an
        offset."""
        return ("symbol", self.words[at]) if self.words[at] else ("address", self.word(at))

    def has_word(self, addr):
        s = self.section_of(addr)
        return s and s["bytes"] and addr + 4 <= s["addr"] + s["size"]

    def word(self, addr):
        s = self.section_of(addr)
        if not self.has_word(addr):
            raise Different(f"{self.name}: no word at {addr:x}")
        return struct.unpack_from("<I", s["bytes"], addr - s["addr"])[0]

    def meaning(self, addr, mark=False):
        """What an address is, in words that hold for another image too: the place in a section of data (the end of
        one can be the start of the next), the instruction of a function, the symbols there; or just a number: a
        register of the chip, a function in its ROM. `mark`: it is one the linker script sets, perhaps at the start
        or the end of a section of code."""
        out, inside = set(), False
        for a, b, s in self.placed:
            if a <= addr <= b:
                inside = inside or addr < b
                if s["index"] not in self.code:
                    out.add((s["name"], addr - a))
                elif mark and addr in (a, b):
                    out.add((s["name"], "end" if addr == b else "start"))
        out |= self.at.get(addr, set()) | self.names.get(addr, set())
        return out if inside or out else {addr}

    def in_table(self, at, f):
        """Whether the word at `at` is in a jump table of the function `f`: one of a row of addresses in `f` behind its
        entry, which `f` loads the address of, and `f` jumps through a register."""
        ops = self.streams[self.functions[f]][0]
        loads = {x[3][1] for x in ops if x[1] == "l32r" and x[3][0] == "address"}
        while at in self.words and not self.words[at] and any(g == f and n for g, n in self.at.get(self.word(at), ())):
            if at in loads:
                return any(x[1] == "jx" for x in ops)
            at -= 4
        return False

    # The code.

    def decode(self):
        """`insn` of the functions, read as the processor would: from a function's start and each place an address or a
        jump names, on to an instruction that never goes on. (Read in a row, the zeros `fill` is about make other
        instructions of the bytes behind them, with jumps of their own.) Every byte of a function has to be one of
        those instructions' or fill."""
        self.insn, self.fill, read = {}, {}, {}
        self.targets = {self.word(at) for at in self.words}
        parts = []  # the functions' places, those that overlap as one
        for a, n in sorted(set(self.functions.values())):
            if parts and a < parts[-1][1]:
                parts[-1][1] = max(parts[-1][1], a + n)
            else:
                parts.append([a, a + n])

        def end(at):
            i = bisect.bisect_right(parts, at, key=lambda p: p[0]) - 1
            return parts[i][1] if i >= 0 and at < parts[i][1] else None

        todo = [a for a, _ in self.functions.values()] + [t for t in self.targets if end(t)]
        read = self.disassemble([(a, b - a) for a, b in parts])
        while todo:
            unread = set()
            while todo:
                at = todo.pop()
                while at not in self.insn and end(at):
                    if at not in read:
                        unread.add(at)
                        break
                    op, args, n, _ = self.insn[at] = read[at]
                    if op.lstrip("_").removesuffix(".n") in JUMP:
                        self.targets.add(args[-1])
                        if end(args[-1]):
                            todo.append(args[-1])
                    if norm(op, args)[0] in ENDS:
                        break
                    at += n
            if unread:
                got = self.disassemble([(a, min(end(a) - a, 48)) for a in sorted(unread)])
                for a in unread - got.keys():
                    raise Different(f"{self.name}: no instruction at {a:x}")
                read.update((a, x) for a, x in got.items() if a not in read)
                todo = list(unread)
            else:
                todo = self.without_fill()
        self.nameless()

    def without_fill(self):
        """The linker keeps the place of a label behind an instruction that never goes on with 1 to 3 zero bytes:
        nothing runs them. Finds these in each function, up to a place something goes to or the function's end;
        returns the places of code nothing goes to, to be read as well."""
        more = []
        for first, size in set(self.functions.values()):
            at, stop, cuts, seen = first, first + size, [], 0
            s = self.section_of(first)
            while at < stop:
                if at in self.insn:
                    at += self.insn[at][2]
                    seen += 1
                    continue
                b = next((b for b in range(at, min(at + 4, stop)) if b in self.insn), stop)
                raw = s["bytes"][at - s["addr"]:b - s["addr"]]
                if len(raw) <= 3 and not any(raw):
                    cuts.append((at, b))
                    at = b
                elif raw[0] or raw[:3] == b"\0\0\0":  # that is `ill`
                    more.append(at)
                    break
                else:
                    raise Different(f"{self.name}: zeros at {at:x} and no jump behind them")
            else:
                if at != stop:
                    raise Different(f"{self.name}: an instruction over the end at {stop:x}")
                if seen != sum(1 for a in range(first, stop) if a in self.insn):
                    raise Different(f"{self.name}: a jump into an instruction in the function at {first:x}")
                self.fill[first, size] = cuts
        return more

    def nameless(self):
        """Code without a sized function symbol: the static functions of Espressif's libraries, whose symbols are
        stripped, and assembly. Each place something refers to begins a piece of it, up to an instruction that never
        goes on; its identity is the function before it and its number behind that. `rest`: the bytes nothing
        refers to."""
        known = {}  # start -> (end, identity)
        for f, (a, n) in self.functions.items():
            known[a] = max(known.get(a, (0, None)), (a + n, f), key=lambda k: (k[0], str(k[1])))
        named = sorted(known)
        found, data = {}, set()
        while True:
            starts = sorted(known)
            new = []
            for t in sorted(t for t in self.targets if t not in known and t not in data):
                s = self.section_of(t)
                if not s or s["index"] not in self.code:
                    continue
                i = bisect.bisect_right(starts, t) - 1
                if i >= 0 and t < known[starts[i]][0]:
                    continue
                stop = starts[i + 1] if i + 1 < len(starts) else s["addr"] + s["size"]
                if new and new[-1][0] + new[-1][1] > t:
                    new[-1] = (new[-1][0], t - new[-1][0])
                new.append((t, min(stop, s["addr"] + s["size"]) - t))
            if not new:
                break
            read = self.disassemble(new)
            for t, n in new:
                at = t
                while at < t + n and at in read:
                    op, args, k, _ = read[at]
                    if op == "l32r" and not self.has_word(args[-1]):
                        break  # no code any more
                    self.insn[at] = read[at]
                    at += k
                    if op.lstrip("_").removesuffix(".n") in JUMP:
                        self.targets.add(args[-1])
                    if norm(op, args)[0] in ENDS:
                        break
                if at == t:
                    data.add(t)  # no instruction: a symbol there has to say what it is
                else:
                    known[t] = found[t] = (at, None)
        number = collections.Counter()
        for t in sorted(found):
            i = bisect.bisect_right(named, t) - 1
            f = known[named[i]][1] if i >= 0 else None
            number[f] += 1
            self.functions["nameless", f, f"code {number[f]} behind {f[2] if f else 'the start'}", number[f]] = (t, found[t][0] - t)
            self.fill[t, found[t][0] - t] = []
        self.rest = {}
        literals = {args[-1] for op, args, _, _ in self.insn.values() if op == "l32r"}
        for i in self.code:
            s = self.elf.sections[i]
            free = bytearray(b"\1") * s["size"]
            for a, n in [*((a, k[0] - a) for a, k in known.items()), *((a, 4) for a in literals | self.words.keys())]:
                if s["addr"] <= a < s["addr"] + s["size"]:
                    free[a - s["addr"]:a - s["addr"] + n] = bytes(n)
            out = bytearray(b for b, f in zip(s["bytes"], free) if f and b)
            self.rest[s["name"]] = bytes(out)
        # Addresses in the code that no instruction loads.
        self.unread = [a for a in sorted(self.words.keys() - literals) if self.section_of(a)["index"] in self.code]

    def disassemble(self, pieces):
        """{address: (op, operands, length, bytes)} of the pieces of code (address, size), each read in a row. They go into one flat
        file, one behind the other, each at an address with the same last two bits (calls and loads count from a
        multiple of 4): objdump, which decodes in a row, then never starts inside of an instruction."""
        blob, parts = bytearray(), []
        for a, n in pieces:
            s = self.section_of(a)
            blob += SPACE
            blob += FILL[(a - len(blob)) % 4]
            parts.append((len(blob), a, n))
            blob += s["bytes"][a - s["addr"]:a - s["addr"] + n]
        tmp = self.elf.path + ".code"
        try:
            with open(tmp, "wb") as f:
                f.write(blob)
            text = run([self.objdump, "-D", "-z", "-b", "binary", "-m", "xtensa", tmp])
        finally:
            if os.path.exists(tmp):
                os.remove(tmp)
        parts.reverse()
        out, start, size = {}, 0, 0
        for l in text.split("\n"):
            m = LINE.match(l)
            if not m:
                continue  # headings; a line missed here is missed in `decode`
            pos = int(m[1], 16)
            while parts and pos >= parts[-1][0]:
                start, addr, size = parts.pop()
            if pos + len(m[2]) // 2 > start + size or m[3].startswith("."):  # between the pieces, or no instruction
                continue
            op, args = m[3], [x.strip() for x in m[4].split(",")] if m[4] else []
            if op.lstrip("_").removesuffix(".n") in TARGET:
                args[-1] = int(args[-1].split()[0], 16) + addr - start & 0xFFFFFFFF
            out[addr + pos - start] = (op, args, len(m[2]) // 2, m[2])
        return out

    def stream(self, first, size):
        """The instructions of a function, a load and call of a function as one `call8`: ([(address, op, operands,
        value)], {address: index}). A value is ("address", a), ("symbol", (name, offset)) or ("number", n)."""
        out, index, loaded = [], {}, {}
        for at in sorted(a for a in range(first, first + size) if a in self.insn):
            op, args = norm(*self.insn[at][:2])
            if at != first and at in self.targets:
                loaded = {}
            index[at] = len(out)
            if (op, args) == NOTHING:
                self.gaps += 1
                continue
            value = None
            if op == "l32r":
                value = self.address(args[-1]) if args[-1] in self.words else ("number", self.word(args[-1]))
                args = args[:-1]
            elif op in TARGET:
                value, args = ("address", args[-1]), args[:-1]
            if op == "callx8" and args[0][1:] in DEAD and args[0] in loaded:
                n = loaded[args[0]]
                value, out[n] = out[n][3], None
                op, args = "call8", []
            if op == "l32r":
                loaded[args[0]] = len(out)
            elif op in JUMPS:
                loaded = {}
            else:
                for r in REG.findall(" ".join(map(str, args))):
                    loaded.pop("a" + r, None)
            out.append((at, op, args, value))
        self.gaps += len(self.fill[first, size])
        before, k = [], 0
        for x in out:
            before.append(k)
            k += x is not None
        before.append(k)
        return [x for x in out if x], {a: before[n] for a, n in index.items()}


def compare(objdump, old, path, twin=True, log=print):
    """Raises `Different` unless the image `path` is the same program as `old` (a path or an `Image`), which the same
    linker made with the same arguments of another object; returns the counts and the `Image`. Without `twin` the
    other object is of another run of the compiler: a function may be compiled otherwise, all else must be the
    same."""
    old = old if isinstance(old, Image) else Image(objdump, old)
    new = path if isinstance(path, Image) else Image(objdump, path)
    wrong, count = [], collections.Counter()

    def same(a, b):
        return a[0] == b[0] and (bool(old.meaning(a[1]) & new.meaning(b[1])) if a[0] == "address" else a[1] == b[1])

    # The same sections, of the same kind, alignment and size; but for the size of the code.
    if list(old.sections) != list(new.sections):
        wrong.append(f"other sections: {sorted(set(old.sections) ^ set(new.sections))}")
    for name in old.sections.keys() & new.sections.keys():
        a, b = old.sections[name], new.sections[name]
        free = a["index"] in old.code or name in RESERVED
        for k in ("type", "flags", "align") + (() if free else ("size",)):
            if a[k] != b[k]:
                wrong.append(f"{name}: {k} {a[k]} | {b[k]}")
        if a["size"] and (not memory(a) or memory(a) != memory(b)):
            wrong.append(f"{name}: at {a['addr']:x} | {b['addr']:x}, in {memory(a)} | {memory(b)}")

    # The same symbols; those of data at the same place of the same section, with the same size; the marks of the
    # linker script with the same meaning.
    def place(image, s):
        if s.section == ABSOLUTE:
            return "absolute", s.size, s.visibility
        sec = image.elf.sections[s.section]
        if s.section in image.code:
            return sec["name"], bool(s.size), s.visibility
        return sec["name"], None if sec["name"] in RESERVED else s.value - sec["addr"], s.size, s.visibility

    for key in sorted(old.symbols.keys() | new.symbols.keys(), key=str):
        a, b = (i.symbols.get(key, []) for i in (old, new))
        count["symbols"] += len(a)
        x, y = [place(old, s) for s in a], [place(new, s) for s in b]
        if x != y or not all(s.value == t.value if s.name in CHIP else old.meaning(s.value, True) & new.meaning(t.value, True)
                             for s, t in zip(a, b) if s.section == ABSOLUTE):
            wrong.append(f"symbol {key[2]}: {x[:3]} | {y[:3]}")
        # A name in the code is one of the same instruction, or of none.
        elif not all(old.at.get(s.value) == new.at.get(t.value) or old.at.get(s.value, set()) & new.at.get(t.value, set())
                     for s, t in zip(a, b) if s.section in old.code):
            wrong.append(f"symbol {key[2]}: at another instruction")

    # The same instructions.
    def text(x):
        return f"{x[0]:x} {x[1]} {','.join(map(str, x[2]))} {x[3] or ''}" if x else "nothing"

    for f in old.functions.keys() ^ new.functions.keys():
        wrong.append(f"{f[2]}: only in one of the images")
    done, otherwise = {}, set()
    for f in sorted(old.functions.keys() & new.functions.keys(), key=str):
        pair = old.functions[f], new.functions[f]
        if pair not in done:
            done[pair] = None
            a, b = old.streams[pair[0]][0], new.streams[pair[1]][0]
            count["functions"] += 1
            count["instructions"] += len(a)
            for n in range(max(len(a), len(b), 1)):
                x, y = a[n] if n < len(a) else None, b[n] if n < len(b) else None
                ok = x and y and x[1:3] == y[1:3] and bool(x[3]) == bool(y[3]) and (not x[3] or same(x[3], y[3]))
                count["calls"] += bool(ok and x[1] == "call8")
                if not ok:
                    done[pair] = f"{f[2]}: instruction {n}: {text(x)} | {text(y)}"
                    if twin or f[0] == "nameless":
                        wrong.append(done[pair])
                    else:
                        count["compiled otherwise"] += 1
                    break
        if done[pair]:
            otherwise.add(f)

    if not old.meaning(old.elf.entry) & new.meaning(new.elf.entry):
        wrong.append(f"the program starts at {old.elf.entry:x} | {new.elf.entry:x}")

    # What objdump shows as the same instruction has the same bytes, in both images: it does not show every bit.
    codes = collections.defaultdict(set)
    for i in (old, new):
        for op, args, _, raw in i.insn.values():
            if op.lstrip("_").removesuffix(".n") not in TARGET:
                codes[op, *args].add(raw)
    wrong += [f"{op} {','.join(args)}: {' and '.join(sorted(raw))}" for (op, *args), raw in codes.items() if len(raw) > 1]

    # The same data, and the same meaning of the addresses in it; the jump tables of a function that is compiled
    # otherwise may name others of its instructions.
    def in_tables(a, b):
        fs = {f for f, _ in old.at.get(old.word(a), ())} & otherwise
        return any(old.in_table(a, f) and new.in_table(b, f) for f in fs)

    for name in old.sections.keys() & new.sections.keys():
        a, b = old.sections[name], new.sections[name]
        if a["index"] in old.code or not a["bytes"] or a["size"] != b["size"]:
            continue
        words = [{w - s["addr"] for w in i.words if s["addr"] <= w < s["addr"] + s["size"]} for i, s in ((old, a), (new, b))]
        if words[0] != words[1]:
            wrong.append(f"{name}: addresses in {len(words[0] ^ words[1])} other places")
            continue
        x, y = bytearray(a["bytes"]), bytearray(b["bytes"])
        for o in sorted(words[0]):
            pair = old.address(a["addr"] + o), new.address(b["addr"] + o)
            if not same(*pair) and (twin or not in_tables(a["addr"] + o, b["addr"] + o)):
                wrong.append(f"{name}+{o:x}: another address")
            x[o:o + 4] = y[o:o + 4] = b"\0" * 4
            count["addresses in data"] += 1
        if x != y:
            n = next(i for i, (p, q) in enumerate(zip(x, y)) if p != q)
            wrong.append(f"{name}+{n:x}: other data")
    for name in old.rest.keys() | new.rest.keys():
        count["bytes nothing refers to"] += len(old.rest.get(name, b""))
        if old.rest.get(name) != new.rest.get(name):
            wrong.append(f"{name}: other bytes outside of the functions ({len(old.rest.get(name, b''))} | {len(new.rest.get(name, b''))})")
    pairs = list(zip(old.unread, new.unread))
    count["addresses no instruction loads"] = len(old.unread)
    if len(old.unread) != len(new.unread) or not all(same(old.address(a), new.address(b)) for a, b in pairs):
        wrong.append(f"addresses in the code that no instruction loads: {len(old.unread)} | {len(new.unread)}")
    count["gaps"] = new.gaps - old.gaps
    count["different"] = len(wrong)
    if wrong:
        for w in wrong[:20]:
            log(w)
        raise Different(f"{len(wrong)} differences, the first: {wrong[0]}")
    return count, new


def code_in_functions(path):
    """Raises `Different` when the object has code outside of its functions: `compare` would not look at it."""
    e, end = Elf(path), {}
    for s in e.sections:
        if s["flags"] & EXEC and s["size"] and ".literal" not in s["name"]:
            end[s["index"]] = 0
    for s in sorted((s for s in e.symbols if s.kind == FUNC and s.section in end), key=lambda s: (s.section, s.value, s.size)):
        if s.value <= end[s.section]:
            end[s.section] = max(end[s.section], s.value + s.size)
    for i, n in end.items():
        if n != e.sections[i]["size"]:
            raise Different(f"{os.path.basename(path)}: {e.sections[i]['name']} has code outside of functions")


def run(cmd):
    p = subprocess.run(cmd, capture_output=True, text=True)
    if p.returncode:
        raise Different(f"{os.path.basename(cmd[0])}: {p.stderr.strip()[-2000:]}")
    return p.stdout


# --- line tables -----------------------------------------------------------


def leb(data, at):
    value = shift = 0
    while True:
        value |= (data[at] & 127) << shift
        shift += 7
        at += 1
        if data[at - 1] < 128:
            return value, at


def units(e, info, abbrev, ranges):
    """The compile units of an object: (place of the offset of its line table in .debug_info, its code sections)."""
    data, ab = e.sections[info]["bytes"], e.sections[abbrev]["bytes"]
    rel = {at: (sym, add) for at, kind, sym, add in e.relocations(info) if kind == R_32}
    spans = {at: sym[4] for at, kind, sym, _ in e.relocations(ranges) if kind == R_32} if ranges else {}
    size = {0x01: 4, 0x05: 2, 0x06: 4, 0x0B: 1, 0x0E: 4, 0x17: 4, 0x19: 0}  # DW_FORM_addr, data*, strp, sec_offset, flag
    at = 0
    while at < len(data):
        length, version, _, address = struct.unpack_from("<IHIB", data, at)
        code, p = leb(data, at + 11)
        q = rel[at + 6][0][1] + rel[at + 6][1]
        while True:  # the abbreviation of the unit's own entry
            c, q = leb(ab, q)
            tag, q = leb(ab, q)
            q += 1
            form = []
            while not form or form[-1] != (0, 0):
                name, q = leb(ab, q)
                kind, q = leb(ab, q)
                form.append((name, kind))
            if c == code:
                break
        if (version, address, tag) != (4, 4, 0x11):
            raise Unknown(f"debug information: unit at {at:x}: version {version}, tag {tag:x}")
        table, code = None, set()
        for name, kind in form[:-1]:
            if kind not in size:
                raise Unknown(f"debug information: form {kind:x}")
            if name == 0x10:  # DW_AT_stmt_list
                table = p
            elif name == 0x11 and p in rel and rel[p][0][4]:  # DW_AT_low_pc
                code.add(rel[p][0][4])
            elif name == 0x55:  # DW_AT_ranges
                if not ranges:
                    raise Unknown(f"debug information: unit at {at:x} has ranges and the object no .debug_ranges")
                r = rel[p][0][1] + rel[p][1]
                while r in spans:
                    code.add(spans[r])
                    r += 8
            p += size[kind]
        if table is not None:
            yield table, code
        at += length + 4


def sequences(data, at):
    """The parts of the line program from `at` on: (start, end, where its first address is)."""
    # DW_LNS_*: how many LEB128 operands; 9 has 2 bytes.
    operands = {1: 0, 2: 1, 3: 1, 4: 1, 5: 1, 6: 0, 7: 0, 8: 0, 9: None, 10: 0, 11: 0, 12: 1}
    start, address = at, None
    while at < len(data):
        op = data[at]
        at += 1
        if op == 0:
            n, at = leb(data, at)
            if data[at] == 2 and address is None:
                address = at + 1
            at += n
            if data[at - n] == 1:
                yield start, at, address
                start, address = at, None
        elif op == 9:
            at += 2
        elif op in operands:
            for _ in range(operands[op]):
                _, at = leb(data, at)


def split_lines(path):
    """One line table for each compile unit of the object, as rustc's own has. Assembly has one table for the whole
    file; binutils' addr2line then takes any address for the unit it read first, and loses the inlined functions.
    Debug information only: no section of the program changes."""
    e = Elf(path)
    by_name = {s["name"]: i for i, s in enumerate(e.sections)}
    if ".debug_line" not in by_name:
        return
    line, info = by_name[".debug_line"], by_name[".debug_info"]
    data = e.sections[line]["bytes"]
    length, version, _, _, header = struct.unpack_from("<IHBBI", data, 0)
    if (length + 4, version, data[12 + 5]) != (len(data), 5, 13):
        raise Unknown("the line table GNU as wrote")
    head = 12 + header
    relocs = sorted(struct.unpack_from("<IIi", e.data, s["offset"] + i) for s in e.rela[line] for i in range(0, s["size"], 12))
    places = [r[0] for r in relocs]
    sections = {at: sym[4] for at, kind, sym, _ in e.relocations(line) if kind == R_32}
    parts = collections.defaultdict(list)
    for a, b, address in sequences(data, head):
        parts[sections[address]].append((a, b))

    out, rela, moved = bytearray(), [], {}

    def table(pieces):
        start = len(out)
        for a, b in [(0, head), *pieces]:
            rela.extend((at - a + len(out), i, add) for at, i, add in relocs[bisect.bisect_left(places, a):bisect.bisect_left(places, b)])
            out.extend(data[a:b])
        struct.pack_into("<I", out, start, len(out) - start - 4)
        return start

    empty = table([])
    for place, code in units(e, info, by_name[".debug_abbrev"], by_name.get(".debug_ranges")):
        pieces = [x for sec in sorted(code) for x in parts.pop(sec, [])]
        moved[place] = table(pieces) if pieces else empty
    if parts:
        raise Unknown(f"debug information: lines of {len(parts)} sections of no unit")

    new = bytearray(e.data)
    for s in e.rela[info]:
        for i in range(0, s["size"], 12):
            at = struct.unpack_from("<I", new, s["offset"] + i)[0]
            if at in moved:
                struct.pack_into("<i", new, s["offset"] + i + 8, moved.pop(at))
    assert not moved
    for index, content in ((line, bytes(out)), (e.rela[line][0]["index"], b"".join(struct.pack("<IIi", *r) for r in rela))):
        new += b"\0" * (-len(new) % 4)
        struct.pack_into("<II", new, e.table + 40 * index + 16, len(new), len(content))
        new += content
    with open(path, "wb") as f:
        f.write(new)


# --- link ------------------------------------------------------------------

MARK = "--short-calls="
# The same image of rustc's own object, as ZRH_SHORT_CALLS=0 makes it: kept beside the other, for its size.
LONG = ".long-calls"


def sha256(path):
    with open(path, "rb") as f:
        return hashlib.sha256(f.read()).hexdigest()


def fingerprint():
    """What decides about the link besides rustc's own arguments: the tools and their switches. An argument of the
    link (tools/cargo-4mb.sh), so that cargo links again when one of them changes."""
    here = os.path.dirname(os.path.abspath(__file__))
    parts = [sha256(os.path.join(here, n)) for n in ("short_calls.py", "short-calls-ldproxy", "cargo-4mb.sh")]
    parts += [f"{k}={os.environ.get(k, '')}" for k in ("ZRH_SHORT_CALLS_DEBUG", "ZRH_SHORT_CALLS_KEEP")]
    return MARK + hashlib.sha256("\n".join(parts).encode()).hexdigest()[:16]


# Without it clang hands Xtensa's assembly to GNU as.
LLVM_OWN = ["-fintegrated-as"]


def llvm_assembler(gcc, args):
    """The clang of ESP-IDF's tools, beside the gcc of its tools: LLVM's own assembler for LLVM's text. Of several
    versions the one that ESP-IDF asks for whose components `args`, the linker's, name."""
    idf = {m[1] for a in args for m in re.finditer(r"(/[^,=]*?)/components/", a)}
    idf = [d for d in sorted(idf) if os.path.exists(os.path.join(d, "tools", "tools.json"))]
    if len(idf) != 1:
        raise Unknown(f"{len(idf)} ESP-IDF among the linker's arguments, not 1: {idf}")
    with open(os.path.join(idf[0], "tools", "tools.json"), encoding="utf-8") as f:
        versions = [v["name"] for t in json.load(f)["tools"] if t["name"] == "esp-clang" for v in t["versions"] if v["status"] == "recommended"]
    tools = os.path.abspath(gcc)
    for _ in range(5):  # tools/xtensa-esp-elf/<version>/xtensa-esp-elf/bin/<gcc>
        tools = os.path.dirname(tools)
    found = [p for v in versions if os.path.exists(p := os.path.join(tools, "esp-clang", v, "esp-clang", "bin", "clang"))]
    if len(found) != 1:
        raise Unknown(f"no esp-clang {versions} in {tools}, which {idf[0]} asks for (idf_tools.py install esp-clang; for the reference image)")
    return found[0]


def rust_object(args):
    """The image's own code among the linker's arguments: (index, the assembly rustc wrote beside it)."""
    at = [i for i, a in enumerate(args) if a.endswith(".rcgu.o")]
    if len(at) != 1:
        raise Unknown(f"{len(at)} Rust objects to link, not 1 (codegen-units = 1, lto = \"fat\")")
    path = args[at[0]]
    # deps/tbr_hub-<hash>.tbr_hub.<hash>-cgu.0.rcgu.o and deps/tbr_hub-<hash>.s
    asm = os.path.join(os.path.dirname(path), os.path.basename(path).split(".", 1)[0] + ".s")
    if not os.path.exists(asm):
        raise Unknown(f"no assembly {asm} (rustc's --emit=asm,link)")
    return at[0], asm


def write(path, lines):
    with open(path, "w", encoding="utf-8") as f:
        f.writelines(l + "\n" for l in lines)


def assemble(gas, lines, text, obj, debug):
    """The assembly, written to `text`, as the object `obj`; without `debug` the same code and nothing for a debugger."""
    if debug:
        # Paths begin in rustc's directory "." and not in the one GNU as runs in.
        write(text, ['\t.file\t0 "." "rust"', *lines])
        run([gas, "--no-target-align", "--longcalls", "--gdwarf-5", "-o", obj, text])
        split_lines(obj)
    else:
        write(text, without_debug(lines))
        run([gas, "--no-target-align", "--longcalls", "-o", obj, text])


def link(args):
    mark = [a for a in args if a.startswith(MARK)]
    if mark != [fingerprint()]:
        raise Unknown(f"called with {mark}, not {fingerprint()} (tools/cargo-4mb.sh)")
    args = [a for a in args if not a.startswith(MARK)]
    at, asm = rust_object(args)
    to = args.index("-o") + 1
    out = args[to]
    gcc = args[args.index("--ldproxy-linker") + 1]
    if not gcc.endswith("-gcc"):
        raise Unknown(f"linker {gcc}")
    tool = lambda name: gcc[:-len("gcc")] + name
    text, short, long_o = out + ".short.s", out + ".short.o", out + ".long.o"
    ref_text, ref_o, ref = out + ".ref.s", out + ".ref.o", out + ".ref"
    keep = os.environ.get("ZRH_SHORT_CALLS_KEEP") == "1"
    report = out + ".short-calls.json"
    for p in (report, out, out + LONG):
        if os.path.exists(p):
            os.remove(p)

    if keep:  # to call this again without rustc
        with open(out + ".link.json", "w") as f:
            json.dump([mark[0], *args], f)

    def ldproxy(obj, elf):
        way = list(args)
        way[at], way[to] = obj, elf
        if subprocess.run(["ldproxy", *way]).returncode:
            raise Unknown("the linker failed")

    say = lambda x: print(x, file=sys.stderr)
    try:
        # The reference: rustc's text as it is, but for debug information, by LLVM's assembler.
        with open(asm, encoding="utf-8") as f:
            lines = f.read().rstrip("\n").split("\n")
        write(ref_text, for_llvm(lines))
        first = subprocess.Popen([llvm_assembler(gcc, args), "--target=xtensa-esp-elf", "-mcpu=esp32s3", *LLVM_OWN, "-c", "-o", ref_o, ref_text])
        # The image: with short calls, by GNU as.
        lines, count = convert(settle(lines))
        assemble(tool("as"), lines, text, short, os.environ.get("ZRH_SHORT_CALLS_DEBUG") != "0")
        del lines
        if first.wait():
            raise Unknown("LLVM's assembler refuses rustc's text")
        run([tool("objcopy"), "--strip-debug", args[at], long_o])
        for obj, elf in ((ref_o, ref), (long_o, out + LONG), (short, out)):
            code_in_functions(obj)
            ldproxy(obj, elf)
        got, image = compare(tool("objdump"), ref, out, log=say)
        count.update(got)
        # And rustc's own object, of the same run: its functions may be compiled otherwise than its text's.
        got, _ = compare(tool("objdump"), out + LONG, image, twin=False, log=say)
        count["compiled otherwise"] = got["compiled otherwise"]
    except BaseException:
        if os.path.exists(out):
            if keep:
                os.replace(out, out + ".refused")
            else:
                os.remove(out)
        raise
    finally:
        # rustc writes the assembly anew before every link: what is left would only be stale.
        for p in () if keep else (asm, text, short, long_o, ref_text, ref_o, ref):
            if os.path.exists(p):
                os.remove(p)
    with open(report, "w") as f:
        json.dump({"elf_sha256": sha256(out), **dict(sorted(count.items()))}, f, indent=1)
        f.write("\n")
    return 0


def report_of(elf):
    """The report `link` left of the image `elf`, and the linked file's path: no report of these bytes, no
    comparison."""
    want = sha256(elf)
    deps = os.path.join(os.path.dirname(os.path.abspath(elf)), "deps")
    for name in sorted(os.listdir(deps)):
        if name.endswith(".short-calls.json"):
            with open(os.path.join(deps, name)) as f:
                got = json.load(f)
            if got["elf_sha256"] == want:
                return got, os.path.join(deps, name.removesuffix(".short-calls.json"))
    raise Different(f"{elf} was not compared")


def show(elf):
    got, _ = report_of(elf)
    print(f"{elf}: {got['functions']} functions, {got['instructions']} instructions, the same "
          f"program as LLVM's assembler makes of rustc's text ({got['compiled otherwise']} of them otherwise in rustc's object); {got['short']} calls written short, {got['left']} left")
    return 0


def long(elf, dest):
    """Copies the image without short calls that was linked with `elf` to `dest`."""
    path = report_of(elf)[1] + LONG
    if not os.path.exists(path):
        raise Unknown(f"no {path}")
    os.makedirs(os.path.dirname(os.path.abspath(dest)), exist_ok=True)
    shutil.copyfile(path, dest)
    return 0


def main(argv):
    if argv == ["hash"]:
        print(fingerprint())
        return 0
    command = {"link": link, "show": show, "long": long}.get(argv[0]) if argv else None
    many = command is link
    if many or command and len(argv) == command.__code__.co_argcount + 1:
        try:
            return command(argv[1:]) if many else command(*argv[1:])
        except (Unknown, Different) as e:
            print(f"error: short calls: {e}\n(docs/short-calls.md; ZRH_SHORT_CALLS=0 builds without them)", file=sys.stderr)
            return 1
    print("usage: short_calls.py hash | link <the linker's arguments> | show <image.elf> | long <image.elf> <out.elf>", file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
