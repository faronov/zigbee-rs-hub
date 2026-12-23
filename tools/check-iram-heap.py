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
Every computed jump (JX) is traced back, on every way to it, to what loaded
its register: a constant, a table of targets, or a reviewed site of
tools/iram-heap-c.txt. Every byte of the executable sections must then be an
instruction reached so, a literal that code loads, or a gap in which no such
instruction can be read at any offset. An invalid instruction, two that
overlap, code over a literal, a jump whose target is not known, a reviewed
site that does not fit, or a gap that could hide one of the kinds is an error.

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
    op, t, s, r = w & 15, w >> 4 & 15, w >> 8 & 15, w >> 12 & 15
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


def writes(w: int) -> tuple[int, ...] | None:
    """The address registers the instruction `w` writes; None: a call, an
    ENTRY, a rotation, or one whose effect is not known here."""
    op, t, s, r, o1, o2 = w & 15, w >> 4 & 15, w >> 8 & 15, w >> 12 & 15, w >> 16 & 15, w >> 20
    if op in (1, 8):  # L32R; L32I.N
        return (t,)
    if op in (10, 11):  # ADD.N, ADDI.N
        return (r,)
    if op == 12:  # MOVI.N, or a branch
        return () if t & 8 else (s,)
    if op == 13:  # MOV.N
        return (t,) if r == 0 else ()
    if op == 2:  # Loads, MOVI, ADDI, ADDMI, S32C1I; stores, cache operations
        return (t,) if r in (0, 1, 2, 9, 10, 11, 12, 13, 14) else ()
    if op == 3:  # LSIU, SSIU
        return (s,) if r & 8 else ()
    if op == 4:  # MAC16 with a load
        return (s,) if o2 in (0, 1, 4, 5, 8, 9) else ()
    if op in (7, 9) or op == 6 and t != 3:  # Branches, S32I.N
        return ()
    if op != 0:  # CALL, ENTRY
        return None
    if o1 == 0:
        if o2 == 0:
            return None if r == 0 and t >= 12 else (t,) if r in (1, 6) else ()  # CALLX; MOVSP, RSIL
        if o2 == 4:
            return None if r == 8 else (t,) if r in (6, 14, 15) else ()  # ROTW; RER, NSA, NSAU
        return (t,) if o2 == 5 else (r,)  # TLB; AND, OR, ADD, ...
    if o1 == 1 and o2 < 14:
        return (t,) if o2 == 6 else (r,)  # XSR; shifts
    if o1 == 2:
        return () if o2 < 5 else (r,)  # Booleans; multiplications and divisions
    if o1 == 3:
        return (t,) if o2 == 0 else () if o2 in (1, 15) else (r,)  # RSR; WSR, WUR; the others, MOVEQZ... too
    if o1 in (4, 5, 10):  # EXTUI; FP0 (some write an address register)
        return (r,)
    if o1 in (8, 9, 11):  # LSXP, SSXP; L32E; FP1
        return (s,) if o1 == 8 and o2 & 1 else (t,) if o1 == 9 and o2 == 0 else ()
    return None


def stack_store(w: int, n: int) -> tuple[int, int] | None:
    """(offset, bytes) of a store relative to a1."""
    if w >> 8 & 15 != 1:
        return None
    if n == 2:
        return ((w >> 12) * 4, 4) if w & 15 == 9 else None  # S32I.N
    size = {4: 1, 5: 2, 6: 4, 15: 4}.get(w >> 12 & 15) if w & 15 == 2 else None  # S8I, S16I, S32I, S32RI
    return ((w >> 16) * size, size) if size else None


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
    slots: dict[Place, tuple[Place, int, int]]  # a JX -> (its first target, stride, count)
    code: list[Place]


PLACE = re.compile(r"([^+ ]+)[+]0x([0-9a-f]+)")


def review(text: str) -> Review:
    out = Review({}, {}, [])
    for number, line in enumerate(text.splitlines(), 1):
        f = line.split("#")[0].split()
        if not f:
            continue
        place = [Place(m[1], int(m[2], 16)) for x in f[1:] if (m := PLACE.fullmatch(x))]
        if f[0] == "slots" and len(f) == 5 and len(place) == 2 and place[0] not in out.slots and int(f[3]) > 0 and int(f[4]) > 0:
            out.slots[place[0]] = (place[1], int(f[3]), int(f[4]))
        elif f[0] == "code" and len(f) == 2 and place and place[0] not in out.code:
            out.code.append(place[0])
        elif f[0] in KINDS and f[0] != "a0" and len(f) == 3 and (f[0], f[1]) not in out.count:
            out.count[f[0], f[1]] = int(f[2])
        else:
            raise SystemExit(f"error: {ALLOWED.name}:{number}: {line.strip()!r}: not `<kind> <function> <how many>`, `slots` or `code`")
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
        self.pointers = {w for _, d in image.data + image.code for (w,) in struct.iter_unpack("<I", d[:len(d) & ~3])}
        self.before: dict[int, set[int]] = collections.defaultdict(set)  # instruction -> those before it
        self.loops: dict[int, set[int]] = collections.defaultdict(set)  # a loop's start -> its ends
        self.roots: set[int] = set()  # where control comes from outside: nothing is known there
        self.jumps: dict[int, int] = {}  # JX -> its register
        self.landing: dict[int, set[int]] = {}  # where they lead -> those that lead there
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
        self.errors += self.follow()[1]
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
        while more := self.follow()[0]:
            self.walk(more)

    def walk(self, todo: list[tuple[int, str]]) -> None:
        while todo:
            start, why = todo.pop()
            if start in self.at or not (section := self.section(start)):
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
                    self.jumps[a] = w >> 8 & 15
                for t in ins.targets:
                    self.before[t].add(a)
                    todo.append((t, f"the branch at {a:#x}"))
                if w & 0xff == 0x76 and w >> 12 & 15 in (8, 9, 10):  # LOOP: its end leads back to its start
                    self.loops[a + ins.size].add(ins.targets[0])
                if not ins.falls:
                    break
                self.before[a + ins.size].add(a)
                a += ins.size

    def follow(self) -> tuple[list[tuple[int, str]], list[str]]:
        """Where the computed jumps lead that is not read yet, and what is
        wrong with them. To be asked again after each reading: it may find
        another way to a jump."""
        wrong, slots = [], {}
        for jump, (to, stride, count) in self.reviewed.slots.items():
            a, first = self.place(jump, wrong), self.place(to, wrong)
            if a is not None and first is not None:
                slots[a] = (jump, first, stride, count)
        # What a register holds depends on the ways the jumps make: until
        # nothing changes.
        for _ in range(20):
            values = {j: self.values(register, j) for j, register in sorted(self.jumps.items())}
            # A table ends where the next one begins.
            tables = {v[1] for vs in values.values() for v in vs if v and v[0] == "table"}
            landing, bad, used = collections.defaultdict(set), [], set()
            for j, vs in values.items():
                start, end = self.span(j)
                unknown = set() if vs else {"nothing known"}
                for value in vs:
                    targets, (how, v) = [], value or ("", 0)
                    if how == "constant" and start <= v < end:
                        targets = [v]
                    elif how == "table":
                        at = v
                        while (t := self.word(at)) is not None and start <= t < end and (at == v or at not in tables):
                            targets.append(t)
                            at += 4
                    elif how == "sum" and j in slots:
                        _, first, stride, count = slots[j]
                        used.add(j)
                        if first >= v and (first - v) % stride == 0 and first + stride * (count - 1) < self.limit(first):
                            targets = [first + stride * i for i in range(count)]
                    if not targets:
                        unknown.add({"": "anything", "sum": f"{v:#x} plus an index, for which no line of {ALLOWED.name} fits"}.get(how, f"a {how} ({v:#x}) that is not its function's"))
                    for t in targets:
                        landing[t].add(j)
                if unknown:
                    bad.append(f"{j:#x} in {self.owner(j)}: a computed jump to {' or '.join(sorted(unknown))}")
            if landing == self.landing:
                break
            self.landing = dict(landing)
        else:
            bad.append("the computed jumps' targets do not settle")
        wrong += bad + [f"slots {jump} in {ALLOWED.name}: no jump there that needs it (stale)" for a, (jump, *_) in slots.items() if a not in used]
        return [(t, f"the jump at {min(js):#x}") for t, js in sorted(self.landing.items()) if t not in self.at], wrong

    def values(self, what: int, at: int, busy: frozenset = frozenset()) -> set[tuple[str, int] | None]:
        """What a register (`what` 0..15), or the stack's word at `what` - 16
        above a1, may hold before the instruction `at`, on every way to it:
        ("constant", v), ("sum", a constant plus an index), ("table", the
        address of the words an index picks it from), None (anything).

        A compiler's spill slot is written by stores relative to a1 only."""
        if (what, at) in busy:
            return set()  # Round a loop: the other ways say what it is.
        busy, out, seen, todo = busy | {(what, at)}, set(), set(), [at]
        while todo:
            a = todo.pop()
            before = self.before.get(a, set()) | self.landing.get(a, set())
            for end in self.loops.get(a, ()):
                before |= {b for b in self.before.get(end, ()) if b + self.at[b][1] == end}
            if a in self.roots:
                out.add(None)
            for b in before - seen:
                seen.add(b)
                w, n = self.at[b]
                written = writes(w)
                if written is None and (w & 15 == 5 or w & 0xfff0cf == 0xc0) and what < (w >> 4 & 3) * 4:
                    written = ()  # CALLn and CALLXn keep the registers below 4n.
                if what < 16:
                    if written is None:
                        out.add(None)
                    elif what in written:
                        out |= self.produced(w, n, b, busy)
                    else:
                        todo.append(b)
                    continue
                stored = stack_store(w, n)
                if stored and stored[0] < what - 12 and what - 16 < stored[0] + stored[1]:
                    out |= self.values(w >> 4 & 15, b, busy) if stored == (what - 16, 4) else {None}
                elif written is None and w & 15 == 6 or written and 1 in written:
                    out.add(None)  # ENTRY, or another a1.
                else:
                    todo.append(b)
        return out

    def produced(self, w: int, n: int, a: int, busy: frozenset) -> set[tuple[str, int] | None]:
        """What the instruction `w` at `a` leaves in the register it writes."""
        op, t, s, r = w & 15, w >> 4 & 15, w >> 8 & 15, w >> 12 & 15
        o1, o2 = w >> 16 & 15, w >> 20
        of = lambda x: self.values(x, a, busy)
        moved = lambda values, by: {(v[0], v[1] + by) if v and v[0] != "table" else None for v in values}
        if op == 1:  # L32R
            v = self.word(self.loads[a])
            return {None if v is None else ("constant", v)}
        if op == 13 or op == 0 and o1 == 0 and o2 == 2 and s == t:  # MOV.N, MOV (OR)
            return of(s)
        if op == 11:  # ADDI.N
            return moved(of(s), t or -1)
        if op == 2 and r in (12, 13):  # ADDI, ADDMI
            return moved(of(s), signed(w >> 16, 8) << (8 if r == 13 else 0))
        if op == 8 or op == 2 and r == 2:  # L32I.N, L32I
            by = (r if n == 2 else w >> 16) * 4
            return of(16 + by) if s == 1 else {("table", v[1] + by) if v and v[0] == "sum" else None for v in of(s)}
        if op == 10 or op == 0 and o1 == 0 and o2 in (8, 9, 10, 11):  # ADD.N, ADD, ADDX2, ADDX4, ADDX8
            bases = [of(t)] + ([of(s)] if op == 10 or o2 == 8 else [])
            constant = [b for b in bases if any(v and v[0] == "constant" for v in b)]
            return {("sum", v[1]) if v and v[0] == "constant" else None for v in constant[0]} if len(constant) == 1 else {None}
        return {None}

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
