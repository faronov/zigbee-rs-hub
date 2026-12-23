#!/usr/bin/env python3
"""Check the code of an image whose Rust heap is partly in the classic
ESP32's IRAM (docs/iram-heap.md) for the accesses that corrupt data there.

IRAM takes aligned 32-bit loads and stores. ESP-IDF's exception handler
(xtensa_loadstore_handler.S) emulates the 8-, 16-bit and unaligned ones and
takes everything else it is entered for as one of those: S32C1I and the
FPU's loads and stores (LSI, SSI, ...) become byte accesses, and a byte or
half-word access with a0 as its data register loses the value. No crash,
wrong data. So:

  - Rust functions: none of them.
  - Any other function (C, the Wi-Fi libraries): no byte or half-word access
    with a0; S32C1I, FPU and MAC16 loads and stores only in the functions
    listed in tools/iram-heap-c.txt with the reason they never reach Rust's
    memory. A function that is not listed fails, so a new ESP-IDF or a new
    driver is looked at before it ships.
  - no Rust function calls pthread_once: it does a compare-and-set on its
    caller's memory (Rust's std has its own Once).
  - the image has the word-wise memcmp and memmove and the atomics that
    work in IRAM, and nothing calls the C library's memcmp or memmove.

Each function's own bytes are scanned (FUNC symbols with their size), from
its first instruction by its control flow, so literal pools and tables
inside or between functions are not taken for code.

    tools/check-iram-heap.py <xtensa objdump> <elf>
    tools/check-iram-heap.py --control <xtensa objdump> <object>   # must find each kind
"""

from __future__ import annotations

import collections
import re
import struct
import subprocess
import sys
from pathlib import Path

ALLOWED = Path(__file__).with_name("iram-heap-c.txt")
# Legacy (what the images are built with) and v0 mangling.
RUST = re.compile(r"^(_ZN.*17h[0-9a-f]{16}E|_R[A-Za-z0-9])")
BYTES = {"l8ui", "l16ui", "l16si", "s8i", "s16i"}
FPU = re.compile(r"^[ls]s(i|iu|x|xu|ip|xp)$")
MAC16 = re.compile(r"(^|\.)ld(inc|dec)$")
# Ends of a straight run.
STOP = {"j", "j.l", "jx", "ret", "ret.n", "retw", "retw.n", "rfe", "rfi", "ill", "ill.n", "break", "break.n"}
TARGET = re.compile(r"([0-9a-f]+)(?: <[^>]*>)?$")
LINE = re.compile(r"^\s*([0-9a-f]+):\t([0-9a-f ]+?)\s*\t(\S+)(?:\s+(.*))?$")


def kind(op: str, args: str) -> str | None:
    """What an instruction does that IRAM does not take."""
    if op in BYTES and args.startswith("a0,"):
        return "a0"
    if op == "s32c1i":
        return "s32c1i"
    if FPU.match(op):
        return "fpu"
    if MAC16.search(op):
        return "mac16"
    return None


def functions(symbols: str) -> list[tuple[int, int, str]]:
    """(address, size, name) of the FUNC symbols of `readelf -sW`."""
    out = {}
    for line in symbols.splitlines():
        f = line.split()
        if len(f) >= 8 and f[3] == "FUNC" and f[6] != "UND":
            size = int(f[2], 0)
            if size:
                out.setdefault((f[6], int(f[1], 16)), (size, f[7]))
    return [(addr, size, name) for (_, addr), (size, name) in sorted(out.items(), key=lambda x: x[0][1])]


def instructions(listing: str) -> dict[int, tuple[int, str, str]]:
    """address -> (length, mnemonic, operands) of `objdump -d`."""
    out = {}
    for line in listing.splitlines():
        if m := LINE.match(line):
            out[int(m[1], 16)] = (len(m[2].replace(" ", "")) // 2, m[3], m[4] or "")
    return out


CALL = re.compile(r"^call\d+$")
LITERAL = re.compile(r", ([0-9a-f]+)")
FORBIDDEN = {"pthread_once": "rust", "memcmp": "any", "memmove": "any"}


def defined(symbols: str) -> set[str]:
    """Every symbol of the image (ESP-IDF's assembly functions have no size)."""
    return {f[7] for f in map(str.split, symbols.splitlines()) if len(f) >= 8 and f[6] != "UND"}


def addresses(symbols: str, names) -> dict[int, str]:
    """address -> name of `names` in `readelf -sW` (the ROM's functions are
    absolute symbols without a size)."""
    out = {}
    for line in symbols.splitlines():
        f = line.split()
        if len(f) >= 8 and f[6] != "UND" and f[7] in names:
            out[int(f[1], 16)] = f[7]
    return out


def references(funcs, ins, at: dict[int, str], word) -> list[str]:
    """Functions that call one of `at` (address -> name) or load its address
    (a call out of `call8`'s range: `l32r`, `callx8`), against FORBIDDEN."""
    out = []
    for addr, size, name in funcs:
        for a in range(addr, addr + size):
            _, op, args = ins.get(a, (1, "", ""))
            if op == "l32r" and (m := LITERAL.search(args)):
                callee = at.get(word(int(m[1], 16)))
            elif CALL.match(op) and (m := TARGET.search(args)):
                callee = at.get(int(m[1], 16))
            else:
                continue
            if callee and (FORBIDDEN[callee] == "any" or RUST.match(name)):
                out.append(f"{name} uses {callee}")
    return out


def loaded(elf: bytes) -> list[tuple[int, bytes]]:
    """(address, bytes) of the sections in the image."""
    out = []
    shoff, (shentsize, shnum) = struct.unpack_from("<I", elf, 32)[0], struct.unpack_from("<HH", elf, 46)
    for i in range(shnum):
        _, kind_, flags, addr, offset, size = struct.unpack_from("<6I", elf, shoff + i * shentsize)
        if kind_ == 1 and flags & 2:  # SHT_PROGBITS, SHF_ALLOC
            out.append((addr, elf[offset:offset + size]))
    return out


def word_at(sections: list[tuple[int, bytes]], a: int) -> int | None:
    for addr, data in sections:
        if addr <= a and a + 4 <= addr + len(data):
            return struct.unpack_from("<I", data, a - addr)[0]
    return None


def words(sections: list[tuple[int, bytes]]) -> set[int]:
    """Every aligned word of the image that looks like a code address: a jump
    table's targets are among them."""
    return {w for _, data in sections for (w,) in struct.iter_unpack("<I", data[:len(data) // 4 * 4]) if 0x4000_0000 <= w < 0x4080_0000}


def reached(addr: int, size: int, ins: dict[int, tuple[int, str, str]], entries: list[int]) -> set[int]:
    """The instructions its control flow reaches from its start and from
    `entries` (where a `jx` through a jump table may land)."""
    end, seen, todo = addr + size, set(), [addr, *entries]
    while todo:
        a = todo.pop()
        while addr <= a < end and a in ins and a not in seen:
            n, op, args = ins[a]
            if op == ".byte":
                break
            seen.add(a)
            if op[0] in "bjl" and not op.startswith("l32") and (m := TARGET.search(args)):
                t = int(m[1], 16)
                if addr <= t < end:
                    todo.append(t)
            a += n
            if op in STOP:
                break
    return seen


def scan(funcs, ins, targets: set[int]) -> dict[str, dict[str, collections.Counter]]:
    """kind -> function -> how many."""
    hits = {k: collections.Counter() for k in ("a0", "s32c1i", "fpu", "mac16")}
    for addr, size, name in funcs:
        body = [a for a in range(addr, addr + size) if a in ins]
        found = [(a, k) for a in body if (k := kind(*ins[a][1:]))]
        if found:
            jumps = any(ins[a][1] == "jx" for a in body)
            walk = reached(addr, size, ins, [t for t in range(addr, addr + size) if t in targets] if jumps else [])
            for a, k in found:
                hits[k][name] += a in walk
    return {k: collections.Counter({n: v for n, v in c.items() if v}) for k, c in hits.items()}


def allowed(text: str) -> dict[str, set[str]]:
    """tools/iram-heap-c.txt: `<kind> <function>` lines under `#` reasons."""
    out = collections.defaultdict(set)
    for line in text.splitlines():
        line = line.split("#")[0].split()
        if line:
            out[line[0]].update(line[1:])
    return out


def problems(hits, names: set[str], allow: dict[str, set[str]]) -> list[str]:
    out = []
    for k, c in hits.items():
        for name, n in sorted(c.items()):
            if RUST.match(name):
                out.append(f"{k}: {n} in Rust function {name}")
            elif k == "a0":
                out.append(f"a0: {n} in {name}: a byte access whose value ESP-IDF's handler loses")
            elif name not in allow.get(k, ()):
                out.append(f"{k}: {n} in {name}, not in {ALLOWED.name}: can it reach Rust's memory?")
    for want in ("__wrap_memcmp", "__wrap_memmove", "__atomic_compare_exchange_4", "LoadStoreErrorHandler", "AlignmentErrorHandler"):
        if want not in names:
            out.append(f"{want} is not in the image")
    for k, listed in allow.items():
        for name in sorted(listed - set(hits.get(k, ()))):
            out.append(f"{k}: {name} is listed in {ALLOWED.name} and has none (stale)")
    return out


def main() -> int:
    args = sys.argv[1:]
    control = args[:1] == ["--control"]
    if len(args) - control != 2:
        print(__doc__, file=sys.stderr)
        return 2
    objdump, elf = args[-2:]
    readelf = objdump.removesuffix("objdump") + "readelf"
    run = lambda *a: subprocess.run(a, check=True, capture_output=True, text=True, errors="replace").stdout
    symbols, sections = run(readelf, "-sW", elf), loaded(Path(elf).read_bytes())
    funcs = functions(symbols)
    ins = instructions(run(objdump, "-d", elf))
    hits = scan(funcs, ins, words(sections))
    rust = sum(bool(RUST.match(f[2])) for f in funcs)
    total = {k: (sum(v for n, v in c.items() if RUST.match(n)), sum(c.values())) for k, c in hits.items()}
    print(f"{len(funcs)} functions ({rust} Rust); in Rust / in all: " + ", ".join(f"{k} {r} / {n}" for k, (r, n) in total.items()))
    if control:
        missing = [k for k in ("s32c1i", "fpu") if not total[k][0]]
        if missing:
            print(f"error: the control's {' and '.join(missing)} not found: the scan does not work", file=sys.stderr)
        return 2 if missing else 0
    if rust < 1000 or not total["s32c1i"][1]:
        print("error: hardly any Rust function, or no S32C1I in any C function: the scan does not work", file=sys.stderr)
        return 2
    found = problems(hits, defined(symbols), allowed(ALLOWED.read_text()))
    found += references(funcs, ins, addresses(symbols, FORBIDDEN), lambda a: word_at(sections, a))
    for p in found:
        print("error:", p, file=sys.stderr)
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main())
