#!/usr/bin/env python3
"""Check the code of an image whose Rust heap is partly in the classic
ESP32's IRAM (docs/iram-heap.md) for the instructions that corrupt data there.

IRAM takes aligned 32-bit loads and stores. ESP-IDF's exception handler
(xtensa_loadstore_handler.S) emulates the 8-, 16-bit and unaligned ones and
takes everything else it is entered for as one of those: S32C1I and the
FPU's loads and stores (LSI, SSI, ...) become byte accesses, L32AI and S32RI
half-word ones, and a byte or half-word access with a0 as its data register
loses the value. No crash, wrong data. So:

  - Rust functions: none of them.
  - Any other function (C, assembly, the Wi-Fi libraries): no byte or
    half-word access with a0; the other kinds only where tools/iram-heap-c.txt
    lists the function with their exact number and the reason they never reach
    Rust's memory. One more in a listed function fails too.
  - no Rust function calls pthread_once: it does a compare-and-set on its
    caller's memory (Rust's std has its own Once).
  - the image has the word-wise memcmp and memmove and the atomics that
    work in IRAM, and nothing calls the C library's memcmp or memmove.

This is about instructions. Which pointers C code and the ROM's functions
(not in the image) are given is the audit in docs/iram-heap.md.

The scan fails closed. It decodes the bytes itself, from every function
symbol, call target, branch target, jump table entry and pointer to an ENTRY
(objdump's listing goes out of step behind literals: it is only compared).
Every byte of the executable sections must then be an instruction reached so,
a literal that code loads, or a gap in which no such instruction can be read
at any offset. An invalid instruction, two that overlap, code over a literal,
a branch out of the code, or a gap that could hide one of the kinds is an
error.

Computed jumps (JX) follow one closed rule. Rust is built without jump tables
(-Cjump-tables=no). A jump is taken if its bytes are GCC's jump table (`Scan.
table`: a bounds check, then nothing but the table's address, ADDX4, a load at
offset 0 and JX, with no other way in), the bound is a constant and every
entry up to it is in the same function; or if tools/iram-heap-c.txt lists its
function, offset and exact bytes with the targets. Any other is an error: what
a register or a stack slot may hold on other ways is never guessed.

    tools/check-iram-heap.py <xtensa objdump> <elf>
    tools/check-iram-heap.py --control <xtensa objdump> <object>   # must find each one
"""

from __future__ import annotations

import bisect
import collections
import re
import struct
import subprocess
import sys
from pathlib import Path
from typing import NamedTuple

ALLOWED = Path(__file__).with_name("iram-heap-c.txt")
# Legacy (what the images are built with) and v0 mangling.
RUST = re.compile(r"^(_ZN.*17h[0-9a-f]{16}E|_R[A-Za-z0-9])")
KINDS = ("a0", "s32c1i", "l32ai", "s32ri", "fpu", "mac16")
# The functions of tools/s32c1i-control and what each must be found with.
CONTROL = {"cas": "s32c1i", "s32c1i_control_add": "s32c1i", "or8": "s32c1i", "cas16": "s32c1i", "swap": "s32c1i", "update": "s32c1i", "scale": "fpu"}
FORBIDDEN = {"pthread_once": "rust", "memcmp": "any", "memmove": "any"}
NEEDED = ("__wrap_memcmp", "__wrap_memmove", "__atomic_compare_exchange_4", "LoadStoreErrorHandler", "AlignmentErrorHandler")

# The core's instructions (LX6: 24-bit, and 16-bit when the first nibble is 8..13).


class Ins(NamedTuple):
    size: int
    targets: tuple[int, ...] = ()
    falls: bool = True
    call: int | None = None
    literal: int | None = None
    computed: bool = False


def signed(v: int, bits: int) -> int:
    return v - (1 << bits) if v >> (bits - 1) else v


def decode(w: int, pc: int) -> Ins | None:
    """The instruction `w` (3 bytes, little endian) at `pc`: its length and
    where control goes; None when the core has none such."""
    op, t, r = w & 15, w >> 4 & 15, w >> 12 & 15
    if op >= 14:
        return None
    if op >= 8:
        if op == 12 and t & 8:  # BEQZ.N, BNEZ.N
            return Ins(2, (pc + 4 + ((t & 3) << 4 | r),))
        if op == 13 and r == 15:
            if t in (0, 1, 6):  # RET.N, RETW.N, ILL.N
                return Ins(2, falls=False)
            return Ins(2) if t in (2, 3) else None  # BREAK.N, NOP.N
        return None if op == 13 and r else Ins(2)
    if op == 0 and w >> 16 == 0 and r == 0:
        m, n = t >> 2, t & 3
        if m == 0:  # ILL
            return Ins(3, falls=False) if w == 0 else None
        if m == 2:  # RET, RETW, JX
            return Ins(3, falls=False, computed=n == 2) if n < 3 else None
        return Ins(3) if m == 3 else None  # CALLX
    if op == 0 and w >> 16 == 0 and r == 3 and t in (0, 1):  # RFE, RFWO, RFI, ...
        return Ins(3, falls=False)
    if op == 0 and w >> 16 & 15 == 8 and w >> 20 not in (0, 1, 4, 5):  # LSX, LSXP, SSX, SSXP
        return None
    if op == 1:  # L32R
        return Ins(3, literal=(pc + 3 & ~3) + ((w >> 8) - 0x10000 << 2))
    if op == 2 and r == 8 or op == 3 and r not in (0, 4, 8, 12):
        return None
    if op == 5:  # CALL0, 4, 8, 12
        return Ins(3, call=(pc & ~3) + (signed(w >> 6, 18) << 2) + 4)
    if op == 6:
        n, m = t & 3, t >> 2
        if n == 0:  # J
            return Ins(3, (pc + 4 + signed(w >> 6, 18),), falls=False)
        if n == 1:  # BEQZ, BNEZ, BLTZ, BGEZ
            return Ins(3, (pc + 4 + signed(w >> 12, 12),))
        if n == 2 or m >= 2:  # BEQI, ..., BGEUI
            return Ins(3, (pc + 4 + signed(w >> 16, 8),))
        if m == 0:  # ENTRY
            return Ins(3)
        if r in (0, 1):  # BF, BT
            return Ins(3, (pc + 4 + signed(w >> 16, 8),))
        return Ins(3, (pc + 4 + (w >> 16),)) if r in (8, 9, 10) else None  # LOOP
    if op == 7:  # B...
        return Ins(3, (pc + 4 + signed(w >> 16, 8),))
    return Ins(3)


# The constants of BGEUI and BLTUI.
B4CONSTU = (0x8000, 0x10000, 2, 3, 4, 5, 6, 7, 8, 10, 12, 16, 32, 64, 128, 256)


def pause(w: int, n: int) -> bool:
    """NOP, NOP.N, MEMW."""
    return w == 0xf03d if n == 2 else w in (0x20f0, 0x20c0)


def touches(w: int, n: int, register: int) -> bool:
    """Whether the instruction `w` could write `register`: one of its
    register fields names it (an immediate may look so too), or it moves the
    register window (calls, ENTRY, ROTW and their neighbours)."""
    if pause(w, n):
        return False
    if n == 3 and (w & 15 == 5 or w & 0xff == 0x36 or w & 0xff000f in (0, 0x400000)):
        return True
    return register in (w >> 4 & 15, w >> 8 & 15, w >> 12 & 15)


def kind(w: int) -> str | None:
    """What the instruction `w` does that IRAM does not take."""
    op, t, r = w & 15, w >> 4 & 15, w >> 12 & 15
    if op == 2:
        if r in (0, 1, 4, 5, 9) and t == 0:  # L8UI, L16UI, S8I, S16I, L16SI
            return "a0"
        return {11: "l32ai", 14: "s32c1i", 15: "s32ri"}.get(r)
    if op == 3 or op == 0 and w >> 16 & 15 == 8:  # LSI, SSI, LSIU, SSIU; LSX, ...
        return "fpu"
    if op == 4 and w >> 20 in (0, 1, 4, 5, 8, 9):  # LDINC, LDDEC, MUL....LDINC, ...
        return "mac16"
    return None


def objdump_kind(op: str, args: str) -> str | None:
    """`kind` of a line of objdump's listing."""
    if op in ("l8ui", "l16ui", "l16si", "s8i", "s16i") and args.startswith("a0,"):
        return "a0"
    if op in ("s32c1i", "l32ai", "s32ri"):
        return op
    if re.match(r"[ls]s(i|iu|x|xu|ip|xp)$", op):
        return "fpu"
    return "mac16" if re.search(r"(^|\.)ld(inc|dec)$", op) else None


class Symbol(NamedTuple):
    addr: int
    size: int
    func: bool
    name: str


class Image(NamedTuple):
    code: list[tuple[int, bytes]]
    data: list[tuple[int, bytes]]
    symbols: list[Symbol]  # of the code sections
    other: dict[str, int]  # name -> address of every other one (the ROM's)


def load(elf: bytes) -> Image:
    """An executable's sections and symbols; an object's code sections, one
    after the other (they all start at 0)."""
    table, (entsize, count, names) = struct.unpack_from("<I", elf, 32)[0], struct.unpack_from("<3H", elf, 46)
    headers = [struct.unpack_from("<10I", elf, table + i * entsize) for i in range(count)]
    text = lambda at: elf[at:elf.index(b"\0", at)].decode("latin1")
    relocatable, free = struct.unpack_from("<H", elf, 16)[0] == 1, 0x1000_0000
    code, data, base = [], [], {}
    for i, (_, type_, flags, addr, offset, size, *_) in enumerate(headers):
        if type_ == 1 and flags & 2 and size:  # SHT_PROGBITS, SHF_ALLOC
            if relocatable:
                addr = base[i] = free
                free += size + 0x1000 & ~0xfff
            (code if flags & 4 else data).append((addr, elf[offset:offset + size]))
    symtab = next(h for h in headers if h[1] == 2)
    # Assembly's labels and the window vectors have no symbol type; nor have
    # the linker script's own (global) symbols, which are no code.
    vectors = [i for i, h in enumerate(headers) if text(headers[names][4] + h[0]).endswith(".vectors")]
    strings, symbols, other = headers[symtab[6]][4], [], {}
    for at in range(symtab[4], symtab[4] + symtab[5], 16):
        name, value, size, info, _, section = struct.unpack_from("<IIIBBH", elf, at)
        value += base.get(section, 0)
        if section and info & 15 < 3:  # NOTYPE, OBJECT, FUNC
            if section < 0xff00 and any(a <= value < a + len(d) for a, d in code):
                symbols.append(Symbol(value, size, info & 15 == 2 or info == 0 or section in vectors, text(strings + name)))
            else:
                other[text(strings + name)] = value
    return Image(sorted(code), sorted(data), symbols, other)


class Place(NamedTuple):
    """`<function>+<offset>` of tools/iram-heap-c.txt."""
    name: str
    offset: int

    def __str__(self) -> str:
        return f"{self.name}+{self.offset:#x}"


class Review(NamedTuple):
    """tools/iram-heap-c.txt."""
    count: dict[tuple[str, str], int]  # (kind, function) -> how many
    jumps: dict[Place, tuple[bytes, Place, Place, int, int]]  # a JX -> (its bytes, what their L32R loads, its first target, stride, count)
    tables: dict[Place, tuple[bytes, int]]  # a JX -> (its bytes, the entries of the table)
    code: list[Place]


PLACE = re.compile(r"([^+ ]+)[+]0x([0-9a-f]+)")


def review(text: str) -> Review:
    out = Review({}, {}, {}, [])
    for number, line in enumerate(text.splitlines(), 1):
        f = line.split("#")[0].split()
        if not f:
            continue
        place = [Place(m[1], int(m[2], 16)) for x in f[1:] if (m := PLACE.fullmatch(x))]
        if f[0] == "jump" and len(f) == 7 and len(place) == 3 and place[0] not in out.jumps and re.fullmatch("([0-9a-f]{2}){9,}", f[2]) and int(f[5]) > 0 and int(f[6]) > 0:
            out.jumps[place[0]] = (bytes.fromhex(f[2]), place[1], place[2], int(f[5]), int(f[6]))
        elif f[0] == "table" and len(f) == 4 and len(place) == 1 and place[0] not in out.tables and re.fullmatch("([0-9a-f]{2}){9,}", f[2]) and int(f[3]) > 0:
            out.tables[place[0]] = (bytes.fromhex(f[2]), int(f[3]))
        elif f[0] == "code" and len(f) == 2 and place and place[0] not in out.code:
            out.code.append(place[0])
        elif f[0] in KINDS and f[0] != "a0" and len(f) == 3 and (f[0], f[1]) not in out.count:
            out.count[f[0], f[1]] = int(f[2])
        else:
            raise SystemExit(f"error: {ALLOWED.name}:{number}: {line.strip()!r}: not `<kind> <function> <how many>`, `jump`, `table` or `code`")
    return out


class Scan:
    def __init__(self, image: Image, reviewed: Review):
        self.image, self.reviewed = image, reviewed
        self.errors: list[str] = []
        self.at: dict[int, tuple[int, int]] = {}  # address -> (word, length)
        self.loads: dict[int, int] = {}  # L32R instruction -> its literal's address (the linker merges equal ones)
        self.literals: set[int] = set()
        self.calls: dict[int, int] = {}  # call instruction -> target
        funcs = [s for s in image.symbols if s.func]
        self.named = {s.addr: s.name for s in sorted(funcs, key=lambda s: (s.addr, not RUST.match(s.name), s.name), reverse=True)}
        self.ends = {}
        for s in funcs:
            self.ends[s.addr] = max(self.ends.get(s.addr, 0), s.addr + s.size)
        self.starts = sorted(self.named)
        self.absolute = set(image.other.values())
        self.pointers = {w for _, d in image.data + image.code for (w,) in struct.iter_unpack("<I", d[:len(d) & ~3])}
        self.before: dict[int, set[int]] = collections.defaultdict(set)  # instruction -> those before it
        self.roots: set[int] = set()  # where control comes from outside
        self.jumps: set[int] = set()
        self.landing: dict[int, set[int]] = collections.defaultdict(set)  # where jumps lead -> those that lead there
        self.listed = {a: line for place, line in {**reviewed.jumps, **reviewed.tables}.items() if (a := self.place(place, self.errors)) is not None}
        self.enter([(s.addr, s.name) for s in funcs])
        # Functions without a symbol (static ones of the Wi-Fi libraries): by
        # a pointer to their ENTRY, then those behind what is known.
        while more := [a for start, gap in self.gaps() for a in self.entries(start, gap) if a in self.pointers]:
            self.enter([(a, "a pointer") for a in more])
        while more := [a for start, gap in self.gaps() for a in self.entries(start, gap)[:1]]:
            self.enter([(a, "an ENTRY behind other code") for a in more])
        for place in reviewed.code:
            a = self.place(place, self.errors)
            if a in self.at:
                self.errors.append(f"code {place} in {ALLOWED.name}: reached without it (stale)")
            elif a is not None:
                self.enter([(a, ALLOWED.name)])
        # The rule again for each jump, with every way into the code known.
        for j in sorted(self.jumps):
            if why := self.targets(j)[1]:
                self.errors.append(f"{j:#x} in {self.owner(j)}: a computed jump " + (f"that {ALLOWED.name} lists, but {why}" if j in self.listed else f"that is not GCC's jump table ({why}) and not listed in {ALLOWED.name}"))
        self.errors += [f"the jump {self.owner(a)}+{a - self.span(a)[0]:#x} in {ALLOWED.name}: none there (stale)" for a in self.listed if a not in self.jumps]
        self.explain()

    def section(self, a: int) -> tuple[int, bytes] | None:
        return next(((base, d) for base, d in self.image.code if base <= a < base + len(d)), None)

    def byte(self, a: int) -> int | None:
        return s[1][a - s[0]] if (s := self.section(a)) else None

    def word(self, a: int) -> int | None:
        for base, d in self.image.data + self.image.code:
            if base <= a and a + 4 <= base + len(d):
                return struct.unpack_from("<I", d, a - base)[0]
        return None

    def owner(self, a: int) -> str:
        i = bisect.bisect_right(self.starts, a) - 1
        if i < 0:
            return "?"
        start = self.starts[i]
        # Behind the end of a function with a size: one without a symbol.
        return self.named[start] + ("" if a < self.ends[start] or self.ends[start] == start else "+static")

    def limit(self, a: int) -> int:
        """Where the function that has `a` ends: a call that does not return
        may be its last instruction."""
        i = bisect.bisect_right(self.starts, a) - 1
        if i >= 0 and a < self.ends[self.starts[i]]:
            return self.ends[self.starts[i]]
        base, d = self.section(a)
        return min([base + len(d), *self.starts[i + 1:i + 2]])

    def place(self, place: Place, wrong: list[str]) -> int | None:
        """The address of `<function>+<offset>`, inside that function."""
        at = [a for a, n in self.named.items() if n == place.name]
        if len(at) == 1 and at[0] + place.offset < self.limit(at[0]):
            return at[0] + place.offset
        wrong.append(f"{place} in {ALLOWED.name}: {'behind its end' if len(at) == 1 else f'{len(at)} functions of that name'}")
        return None

    def enter(self, todo: list[tuple[int, str]]) -> None:
        """Reads what control reaches from outside at `todo`, and what the
        computed jumps there lead to."""
        self.roots.update(a for a, _ in todo)
        self.walk(todo)
        known: set[int] = set()
        while more := {j: to for j in sorted(self.jumps - known) if (to := self.targets(j)[0])}:
            for j, targets in more.items():
                known.add(j)
                for t in targets:
                    self.landing[t].add(j)
                self.walk([(t, f"the jump at {j:#x}") for t in targets])

    def walk(self, todo: list[tuple[int, str]]) -> None:
        while todo:
            start, why = todo.pop()
            if start in self.at:
                continue
            if not (section := self.section(start)):
                if not (why.startswith("the call") and start in self.absolute):  # A function of the ROM.
                    self.errors.append(f"{start:#x}: outside the image's code, reached from {why}")
                continue
            (base, d), a, limit = section, start, self.limit(start)
            while a not in self.at and a < limit:
                if a + 3 > limit and not any(d[a - base:limit - base]):
                    break  # Padding behind a call that does not return.
                w = int.from_bytes(d[a - base:a - base + 3].ljust(3, b"\xff"), "little")
                ins = decode(w, a)
                if ins is None or a + ins.size > min(limit, base + len(d)):
                    self.errors.append(f"{a:#x} in {self.owner(a)}: no instruction ({w:#08x}), reached from {why}")
                    break
                self.at[a] = (w if ins.size == 3 else w & 0xffff, ins.size)
                if ins.literal is not None:
                    self.loads[a] = ins.literal
                    self.literals.add(ins.literal)
                if ins.call is not None:
                    self.calls[a] = ins.call
                    self.roots.add(ins.call)
                    todo.append((ins.call, f"the call at {a:#x}"))
                if ins.computed:
                    self.jumps.add(a)
                for t in ins.targets:
                    self.before[t].add(a)
                    todo.append((t, f"the branch at {a:#x}"))
                if not ins.falls:
                    break
                self.before[a + ins.size].add(a)
                a += ins.size

    def targets(self, j: int) -> tuple[list[int], str]:
        """Where the computed jump at `j` leads, or why that is not known."""
        if j not in self.listed:
            return self.table(j)
        want, *leads = self.listed[j]
        at = [a for a in range(j + 3 - len(want), j + 3) if a in self.at]
        bases = [a for a in at if a in self.loads]
        # The offset in an L32R is the linker's: what it loads is compared.
        have = b"".join((self.at[a][0] & (0xff if a in bases else 0xffffff)).to_bytes(self.at[a][1], "little") for a in at)
        if have != want or len(bases) != 1:
            return [], f"its bytes are {have.hex()}"
        loaded = self.word(self.loads[bases[0]])
        if len(leads) == 1:
            return self.entries_of(loaded, leads[0], j)
        loads, first, stride, count = leads
        wrong: list[str] = []
        base, to = self.place(loads, wrong), self.place(first, wrong)
        if wrong:
            return [], wrong[0]
        if loaded != base:
            return [], f"what it loads is not {loads}"
        if to + stride * (count - 1) >= self.limit(to):
            return [], f"its last target is behind the end of {first.name}"
        return [to + stride * i for i in range(count)], ""

    def entries_of(self, table: int | None, count: int, j: int) -> tuple[list[int], str]:
        """The `count` words at `table`, each an address in the function of `j`."""
        start, end = self.span(j)
        entries = [] if table is None or table % 4 else [self.word(table + 4 * i) for i in range(count)]
        if not entries or any(e is None or not start <= e < end for e in entries):
            return [], f"not each of its {count} entries is in its function"
        return sorted(set(entries)), ""

    def table(self, j: int) -> tuple[list[int], str]:
        """The targets of the jump at `j` if it is GCC's jump table, exactly:

            bltu aL, aI, default    or bgeui aI, N, default
                                    or bgeu aL, aI / bltui aI, N to the next:
            l32r aB, table
            addx4 aS, aI, aB
            l32i aJ, aS, 0
            jx aJ

        Between them only NOP and MEMW and no other way in; aL by a MOVI in
        the straight line before the check. Else why it is not."""
        block, a = [], j
        while len(block) < 4 or pause(*self.at[a]):
            top = a
            if not block or not pause(*self.at[a]):
                block.append(a)
            if (a := self.only(a)) is None:
                return [], f"other ways lead to {top:#x}"
            if (len(block) < 4 or pause(*self.at[a])) and a + self.at[a][1] != top:
                return [], f"a branch leads to {top:#x}"
        fields = lambda w: (w >> 4 & 15, w >> 8 & 15, w >> 12 & 15)  # t, s, r
        (jx, _), (load, size), (scale, _), (base, _) = (self.at[x] for x in block)
        loaded, sum_, _ = fields(load)
        if load & (0xf00f if size == 2 else 0xfff00f) != (8 if size == 2 else 0x2002) or fields(jx)[1] != loaded:
            return [], "no load at offset 0 before it"
        table, index, to = fields(scale)
        if scale & 0xff000f != 0xa00000 or to != sum_:
            return [], "no ADDX4 before its load"
        if base & 15 != 1 or fields(base)[0] != table or table == index:
            return [], "no L32R before its ADDX4"
        check, size = self.at[a]
        t, s, r = fields(check)
        inside, count = a + size == top, None  # The check falls through to the table, or branches to it.
        if inside == (top in decode(check, a).targets):
            return [], "its bounds check leads there both ways"
        if size == 3 and check & 0xf00f == (0x3007 if inside else 0xb007) and t == index:  # BLTU, BGEU
            count = self.constant(s, a)
            count = None if count is None else count + 1
        elif size == 3 and check & 0xff == (0xf6 if inside else 0xb6) and s == index:  # BGEUI, BLTUI
            count = B4CONSTU[r]
        if not count or count > 1024:
            return [], "no bounds check with a constant before it"
        return self.entries_of(self.word(self.loads[block[3]]), count, j)

    def only(self, a: int) -> int | None:
        """The instruction that leads to `a`, if nothing else does."""
        before = self.before.get(a, ())
        return next(iter(before)) if len(before) == 1 and a not in self.roots and not self.landing.get(a) else None

    def constant(self, register: int, a: int) -> int | None:
        """What a MOVI in the straight line before `a` puts there, if no
        instruction since could write it."""
        while (b := self.only(a)) is not None and b + self.at[b][1] == a:
            w, n = self.at[b]
            if n == 2 and w & 0x8f == 12 and w >> 8 & 15 == register:  # MOVI.N
                v = w & 0x70 | w >> 12
                return v if v < 96 else None  # The others are negative.
            if n == 3 and w & 0xf0ff == 0xa002 | register << 4:  # MOVI
                return w & 0xf00 | w >> 16
            if touches(w, n, register):
                return None
            a = b
        return None

    def span(self, a: int) -> tuple[int, int]:
        """The function that has `a`: from its symbol, or its ENTRY."""
        i = bisect.bisect_right(self.starts, a) - 1
        start = self.starts[i] if i >= 0 else 0
        if self.ends.get(start, 0) <= a:
            start = max((x for x in range(max(start, a - 0x4000), a) if x in self.at and self.at[x][0] & 0xff == 0x36), default=start)
        return start, self.limit(a)

    def gaps(self):
        """(address, bytes) of what is neither reached nor a literal."""
        for base, d in self.image.code:
            seen = bytearray(len(d))
            for spans in (((a, n) for a, (_, n) in self.at.items()), ((a, 4) for a in self.literals)):
                for a, n in spans:
                    if base <= a < base + len(d):
                        seen[a - base:a - base + n] = b"\1" * n
            for m in re.finditer(b"\0+", bytes(seen)):
                yield base + m.start(), d[m.start():m.end()]

    @staticmethod
    def entries(start: int, gap: bytes) -> list[int]:
        """The words of a gap that read `entry a1, ...`. What is before the
        first are its literals (else the gap stays one)."""
        return [start + i for i in range(-start % 4, len(gap) - 2, 4) if gap[i] == 0x36 and gap[i + 1] & 15 == 1]

    def explain(self) -> None:
        for a in sorted(self.at):
            if a not in self.roots and not self.before.get(a) and not self.landing.get(a):
                self.errors.append(f"{a:#x} in {self.owner(a)}: read, but nothing leads there")
        end = 0
        for a in sorted(self.at):
            if a < end:
                self.errors.append(f"{a:#x} in {self.owner(a)}: two readings of the same bytes")
            end = a + self.at[a][1]
        code = {x for a, (_, n) in self.at.items() for x in range(a, a + n)}
        for a, lit in sorted(self.loads.items()):
            if any(x in code for x in range(lit, lit + 4)):
                self.errors.append(f"{lit:#x} in {self.owner(lit)}: code, and the literal of {a:#x} in {self.owner(a)}")
        for start, d in self.gaps():
            if not any(d):
                continue  # Padding.
            around = d + b"".join((self.byte(start + len(d) + i) or 0).to_bytes(1, "little") for i in range(2))
            hidden = sorted({k for i in range(len(d)) if around[i] & 15 < 8 and (k := kind(int.from_bytes(around[i:i + 3], "little")))})
            if hidden:
                self.errors.append(f"{start:#x}: {len(d)} B behind {self.owner(start)} that nothing reaches could hide {', '.join(hidden)}")

    def hits(self) -> dict[str, collections.Counter]:
        out = {k: collections.Counter() for k in KINDS}
        for a, (w, n) in self.at.items():
            if n == 3 and (k := kind(w)):
                out[k][self.owner(a)] += 1
        return out

    def references(self) -> list[str]:
        """Functions that call one of FORBIDDEN or load its address."""
        names = {**self.image.other, **{s.name: s.addr for s in self.image.symbols}}
        at = {names[n]: n for n in FORBIDDEN if n in names}
        used = [(a, at.get(t)) for a, t in self.calls.items()] + [(a, at.get(self.word(lit))) for a, lit in self.loads.items()]
        out = {(self.owner(a), callee) for a, callee in used if callee}
        return [f"{name} uses {callee}" for name, callee in sorted(out) if FORBIDDEN[callee] == "any" or RUST.match(name)]


LINE = re.compile(r"^\s*([0-9a-f]+):\t([0-9a-f ]+?)\s*\t(\S+)(?:\s+(.*))?$")


def compare(scan: Scan, listing: str) -> tuple[int, list[str]]:
    """Where objdump lists an instruction that is reached, it must read it the
    same way. With how many it has."""
    out, same = [], 0
    for line in listing.splitlines():
        if (m := LINE.match(line)) and (ins := scan.at.get(int(m[1], 16))):
            same += 1
            length, op, args = len(m[2].replace(" ", "")) // 2, m[3], m[4] or ""
            if op == ".byte" or length != ins[1] or objdump_kind(op, args) != (kind(ins[0]) if ins[1] == 3 else None):
                out.append(f"0x{m[1]}: objdump reads {op} {args}, this check something else")
    return same, out


def problems(hits: dict[str, collections.Counter], names: set[str], reviewed: Review) -> list[str]:
    out = []
    for k, c in hits.items():
        for name, n in sorted(c.items()):
            want = reviewed.count.get((k, name))
            if RUST.match(name):
                out.append(f"{k}: {n} in Rust function {name}")
            elif k == "a0":
                out.append(f"a0: {n} in {name}: a byte access whose value ESP-IDF's handler loses")
            elif want is None:
                out.append(f"{k}: {n} in {name}, not in {ALLOWED.name}: can it reach Rust's memory?")
            elif want != n:
                out.append(f"{k}: {n} in {name}, {want} reviewed in {ALLOWED.name}: can the others reach Rust's memory?")
    out += [f"{want} is not in the image" for want in NEEDED if want not in names]
    out += [f"{k}: {name} is listed in {ALLOWED.name} and has none (stale)" for k, name in sorted(reviewed.count) if not hits[k][name]]
    return out


def control(hits: dict[str, collections.Counter]) -> list[str]:
    """What of CONTROL was not found (mangled `…3cas17h…E` or `…3cas`)."""
    has = lambda k, f: any(name == f or f"{len(f)}{f}17h" in name or name.endswith(f"{len(f)}{f}") for name in hits[k])
    return [f"{f} ({k})" for f, k in CONTROL.items() if not has(k, f)]


def main() -> int:
    args = sys.argv[1:]
    is_control = args[:1] == ["--control"]
    if len(args) - is_control != 2:
        print(__doc__, file=sys.stderr)
        return 2
    objdump, elf = args[-2:]
    image = load(Path(elf).read_bytes())
    reviewed = review("" if is_control else ALLOWED.read_text())
    scan = Scan(image, reviewed)
    hits = scan.hits()
    names = {s.name for s in image.symbols}
    rust = sum(bool(RUST.match(n)) for n in scan.named.values())
    print(f"{len(scan.named)} functions ({rust} Rust), {len(scan.at)} instructions; in Rust / in all: "
          + ", ".join(f"{k} {sum(v for n, v in c.items() if RUST.match(n))} / {sum(c.values())}" for k, c in hits.items()))
    if is_control:
        # An object's literals and calls are not linked: only what is found counts.
        missing = control(hits)
        if missing:
            print(f"error: the control's {', '.join(missing)} not found: the scan does not work", file=sys.stderr)
        return 2 if missing else 0
    same, differ = compare(scan, subprocess.run([objdump, "-d", elf], check=True, capture_output=True, text=True, errors="replace").stdout)
    print(f"objdump has {same} of them; {len(scan.jumps)} computed jumps, each with its targets")
    if rust < 1000 or not hits["s32c1i"] or same < len(scan.at) * 9 // 10:
        print("error: hardly any Rust function, no S32C1I in any C function, or another listing than the code: the scan does not work", file=sys.stderr)
        return 2
    found = scan.errors + differ + problems(hits, names | set(image.other), reviewed) + scan.references()
    for p in found:
        print("error:", p, file=sys.stderr)
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main())
