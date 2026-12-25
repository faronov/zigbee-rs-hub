#!/usr/bin/env python3
"""Worst-case stack depth of FreeRTOS tasks in an Xtensa firmware ELF.

The windowed ABI puts a function's whole frame in one instruction, its
`entry a1, N`. This sums those frames along the deepest path of a static
call graph built from the disassembly and checks each task's sum against
its stack size less a reserve (default 1 KiB: the interrupt frame the
task's stack takes, the coprocessor save area, the FreeRTOS canary).

Edges: direct `call0/4/8/12` targets, and the functions whose address an
`l32r` loads (Rust code calls through `l32r` + `callx8`, often from a stack
slot it filled in the prologue), unless that address is only ever passed
on: as a call's argument or stored into memory outside the frame (a
thread's or a task's entry, an HTTP handler, an event callback). The
address is followed through register moves and frame slots in address
order; when it is neither called nor passed on there (control flow is not
followed), it counts as called. An `l32r` into a1, the stack pointer of the
windowed ABI, is never one: no code loads a function's address there, only
bytes objdump decodes out of step do (data or padding after a `retw` in
ESP-IDF's C code, 148 of them in a gateway image). Their PC-relative
"literal" moves with the layout: in one build such a load in
`lwip_recvfrom` named `core::slice::sort::stable::driftsort_main`, a
4 KiB frame, and put it on the network thread's path.

A loaded word that equals a function's address can also be a number: the
upper half of the `f64` 5.0 is 0x40140000, and in one zrh-lite the linker
put `Hub::end_request` exactly there, which gave
`generic::generic_entities`, where 5.0 is an entity's limit, a call of it
and the application thread 14 KB too much. The bytes do not tell the two
apart, the linker does: an address has a relocation, a number has none. The
images are linked with `--emit-relocs`, which keeps them in the ELF
([`relocations`]; nothing of the image itself changes), and only a word
with one is an address. An ELF without them is refused, and so is a word
without one that is called.

Not followed: `pthread_task_func` (a thread's entry: it runs on the new
thread's stack), the panic, abort and out-of-memory paths (the boot ends
there) and calls through a vtable, which the disassembly does not show.
`--dyn CALLER=PATTERN` adds such calls back: edges from CALLER to every
`FnOnce` vtable shim that loads a function whose name contains PATTERN
(`A&B`: one with A and one with B). Each pattern must match a closure,
else the check fails (exit 2): a pattern that no longer matches the code
would drop its path silently. `--dyn-if WHEN CALLER=PATTERN` is the same,
required only when a function's name contains WHEN (a backend the image
links), skipped otherwise; at least one WHEN must hold. The gateway's hub
start needs them: `App::start_backend` starts the backend's coordinator
through a `Box<dyn FnOnce>` closure, one per backend in the image.
`--edge CALLER=PATTERN` (`--edges FILE`: one a line,
tools/stack-edges.txt) adds the other calls through a trait object or a
function pointer: edges from CALLER (or its GCC clones, `NAME$isra$0`) to
every function whose name contains PATTERN (the trait's implementations,
the handlers a C library calls; each must match). `CALLER=+BYTES` allows
BYTES for what CALLER calls without a disassembly (the ROM's newlib: its
`vfprintf`, its stdio), as a callee of that frame. `CALLER=-NAME` takes
CALLER's direct call of the function NAME (exact) out: one that is never
made, for the reason stated next to it; the call must be there, so the
line goes when the code does. `--task-if WHEN
NAME=SIZE:ROOT` checks a task only when a function's name contains WHEN
(a backend's worker thread in an image with that backend).

A recursion (a strongly connected component of the graph) needs a stated
depth: `--recursions FILE` (`DEPTH FUNCTION [alone] [in=FUNCTION]
[@TASK,…]` per line, tools/stack-recursion.txt) or `--recursion
DEPTH:FUNCTION`. A line names a recursion when FUNCTION is exactly the name
of one of its functions (`alone`: the only one; `in=`: and the other that
of another; `@`: on those tasks only), and states that FUNCTION is active
at most DEPTH times at once on the stack. Every cycle of the recursion must
pass through a function its lines name: the check verifies it (the
recursion without those functions has no cycle left), so a new cycle,
which no line accounts for, fails the task, as does a recursion no line
names. The bound takes every simple path through a recursion (the deepest,
whatever order the calls are tried in) and adds, for each named function
in the order of the lines, its depth times the heaviest cycle through it
that avoids the functions named before it (a cycle counts for the first
named function on it). When those cycles are the function's calls to
itself, the first is on the simple path: DEPTH less one, and DEPTH − 1 is
how many such calls nest at once (a line after another: besides those on
the cycles of the lines before it).

objdump prints some functions undecoded, as data, following the ELF's
`.xt.prop` table (0.5.0's `Backend::ezsp` among them): the ELF is copied
without `.xt.prop` and `.xt.lit` first (`objcopy`, found next to objdump).
Without it objdump also decodes the data in the text section as
instructions, under the symbol before it; a function's instructions end
where its symbol's size (the ELF symbol table) does. (A table of `f64`
constants after a `hub_ncp::driver::Client::call` decoded to a `call4`
landing exactly on `zrh_gateway::hub::start_thread`: an edge from the
console's path into the hub's start.) Copied or not, the ELF has
alignment fill after some returns and jumps (no `.xt.prop` survives the
link to say it is no code), which objdump decodes as instructions: the
code after it decoded out of step until the two met again, its calls
unseen and garbage calls seen (in zrh-gw90 a branch landed inside a
decoded instruction in 1 182 of 7 856 functions, 32 of them Rust;
`httpd_sess_process`'s call of `httpd_req_new` was one). Each such
function is decoded again from those branch targets ([`resync`]); what
is left is the Wi-Fi and PHY libraries' (78 functions in zrh-gw90), whose
gaps are not fill after a stop.

    tools/stack-check.py <xtensa objdump> <elf> \\
        --task main=8192:main_task \\
        --task hub-start=12288:zrh_gateway::hub::start_thread \\
        --dyn-if 'EzspCoordinator as hub_coord::coord::Coordinator' \\
            'zrh_gateway::hub::start_app=hub_ezsp::&hub_coord::watchdog::Watchdog::start'

Exit 1 when a task's worst path does not fit or a recursion it reaches
has no stated depth, 2 when a root or a caller is missing (inlined: it
needs `#[inline(never)]`) or a required `--dyn` or `--edge` pattern
matches nothing.
"""

import argparse
import os
import re
import struct
import subprocess
import sys
import tempfile

FN = re.compile(r"^([0-9a-f]{8}) <(.+)>:$")
# A function in `objdump -t`: address, size (flags and section between).
SYM = re.compile(r"^([0-9a-f]{8}) .{6}F \S+\t([0-9a-f]{8}) ")
ADDR = re.compile(r"^\s*([0-9a-f]+):")
ENTRY = re.compile(r"\tentry\ta1, (0x[0-9a-f]+|\d+)$")
CALL = re.compile(r"\tcall(?:0|4|8|12)\t([0-9a-f]{8}) <(.+)>$")
# The literal's address, what is in it, the function there.
L32R = re.compile(r"\tl32r\ta\d+, ([0-9a-f]{8}) <.*> \(([0-9a-f]{8}) <(.+)>\)$")

# Code: the ESP32's IRAM (0x4008…) and flash text (0x400d…), the S3's IRAM
# (0x4037…) and flash text (0x42…).
CODE_LO, CODE_HI = 0x40000000, 0x44000000

# Paths that end the boot (or run on another stack): not followed. Exact
# names, prefixes ending in `::`, and the panic, failure and out-of-memory
# helpers of Rust's own crates (`core::slice::index::slice_end_index_len_fail`,
# `std::sys::…::Mutex::lock::fail`, `core::result::unwrap_failed`,
# `alloc::alloc::handle_alloc_error`, …).
DEFAULT_EXCLUDE = (
    "pthread_task_func",
    "rust_begin_unwind",
    "__rustc::rust_begin_unwind",
    "__rust_start_panic",
    "abort",
    "__assert_func",
    "esp_system_abort",
    "panic_abort",
)
STD_FAILURE = re.compile(r"^(core|std|alloc|__rustc)::[^<]*(fail|panic|alloc_error|oom|handle_error|capacity_overflow)")

SHIM = "{{vtable.shim}}"


INSN = re.compile(r"^\s*[0-9a-f]+:\t[0-9a-f]+\s*\t(\S+)(?:\t(.*))?$")
# Instructions that write no address register named first.
NO_WRITE = ("s8i", "s16i", "s32i", "s32e", "ssi", "b", "j", "ret", "loop", "wsr", "wur", "memw", "nop", "extw",
            "isync", "dsync", "esync", "rsync", "ill", "break", "waiti", "entry", "call")
# Argument registers of a call by window increment (call0's are a2-a7).
ARGS = {0: range(2, 8), 4: range(6, 12), 8: range(10, 16), 12: range(14, 16)}


def increment(op):
    m = re.match(r"callx?(\d+)$", op)
    return int(m.group(1)) if m else 8


def pointer_use(insns, i, reg):
    """What becomes of the function address an `l32r` at `i` loaded into
    `reg`, followed through register moves and stack slots (a1) in address
    order: `called` (a `callx` target), `passed` (a call's argument, or
    stored into memory other than the frame: a callback, run elsewhere or
    later) or `unknown`."""
    regs, slots = {reg}, set()
    for op, a in insns[i + 1:]:
        if op.startswith("call"):
            n = increment(op)
            if op.startswith("callx") and a[0] in regs:
                return "called"
            if any(f"a{r}" in regs for r in ARGS[n]):
                return "passed"
            regs -= {f"a{r}" for r in range(n, 16)} if n else set()
        elif op in ("mov", "mov.n") or (op == "or" and len(a) == 3 and a[1] == a[2]):
            (regs.add if a[1] in regs else regs.discard)(a[0])
        elif op in ("l32i", "l32i.n"):
            (regs.add if a[1] == "a1" and a[2] in slots else regs.discard)(a[0])
        elif op in ("s32i", "s32i.n"):
            if a[0] in regs:
                if a[1] != "a1":
                    return "passed"
                slots.add(a[2])
            elif a[1] == "a1":
                slots.discard(a[2])
        elif a and a[0].startswith("a") and (not op.startswith(NO_WRITE) or op == "s32c1i"):
            regs.discard(a[0])
        if not regs and not slots:
            break
    return "unknown"


class NoRelocation(Exception):
    """A word is called although the linker relocated nothing there."""


class Graph:
    """Functions of a disassembly: frame (`entry` size) and callees."""

    def __init__(self):
        self.frame = {}
        self.name = {}
        self.callees = {}
        self.loads = {}
        self.by_name = {}

    @classmethod
    def parse(cls, lines, sizes=None, relocated=None):
        """`sizes`: function start address -> its symbol's size; the lines
        past it (data decoded as code) are not the function's. `relocated`:
        where the ELF has an address ([`relocations`]); None: not known,
        every word that equals a function's address counts as one."""
        g = cls()
        sizes = sizes or {}
        funcs = []
        end = None
        for line in lines:
            line = line.rstrip("\n")
            m = FN.match(line)
            if m:
                cur = int(m.group(1), 16)
                g.name[cur] = m.group(2)
                g.frame[cur] = 0
                g.by_name.setdefault(m.group(2), []).append(cur)
                funcs.append((cur, []))
                end = cur + sizes[cur] if sizes.get(cur) else None
                continue
            if not funcs:
                continue
            if end is not None:
                m = ADDR.match(line)
                if m and int(m.group(1), 16) >= end:
                    continue
            m = INSN.match(line)
            if m:
                funcs[-1][1].append((line, m.group(1), [x.strip() for x in (m.group(2) or "").split(",")]))
        for a, body in funcs:
            g.callees[a], g.loads[a] = g._edges(a, body, relocated)
        # Only edges to known functions (ROM ones have no disassembly).
        for a in g.callees:
            g.callees[a] = {t for t in g.callees[a] if t in g.name}
            g.loads[a] = {t for t in g.loads[a] if t in g.name}
        return g

    def _edges(self, a, body, relocated=None):
        """Callees: direct calls, and the functions whose address an `l32r`
        loads unless every such address is only passed on (a thread's or a
        task's entry, an HTTP handler, an event callback)."""
        insns = [(op, args) for _, op, args in body]
        calls, use = set(), {}
        for i, (line, op, args) in enumerate(body):
            if i == 0 or (i == 1 and self.frame[a] == 0):
                m = ENTRY.search(line)
                if m:
                    self.frame[a] = int(m.group(1), 0)
                    continue
            m = CALL.search(line)
            if m:
                if "+" not in m.group(2) and CODE_LO <= int(m.group(1), 16) < CODE_HI:
                    calls.add(int(m.group(1), 16))
                continue
            m = L32R.search(line)
            # Never into a1 (the stack pointer): misdecoded bytes (module docs).
            if m and "+" not in m.group(3) and args and args[0] != "a1":
                t = int(m.group(2), 16)
                if CODE_LO <= t < CODE_HI:
                    u = pointer_use(insns, i, args[0])
                    if relocated is not None and int(m.group(1), 16) not in relocated:
                        if u == "called":
                            raise NoRelocation(f"{self.name[a]} calls what this loads, but the ELF has no relocation at 0x{m.group(1)}: {line.strip()}")
                        continue  # A number.
                    prev = use.get(t)
                    # called > unknown > passed
                    if prev is None or u == "called" or (u == "unknown" and prev == "passed"):
                        use[t] = u
        return calls | {t for t, u in use.items() if u != "passed"}, set(use) | calls

    def find(self, name):
        return self.by_name.get(name, [])

    def add_dyn(self, caller, pattern):
        """Edges from `caller` to the vtable shims loading a function
        whose name contains `pattern` (`A&B`: one with A and one with B)."""
        parts = pattern.split("&")
        shims = [
            a
            for a, n in self.name.items()
            if SHIM in n and all(any(p in self.name[t] for t in self.loads[a]) for p in parts)
        ]
        for c in self.find(caller):
            self.callees[c].update(shims)
        return shims

    def skipped(self, exclude):
        """The functions not followed: `exclude` (names, prefixes ending in
        `::`) and the standard library's failure paths."""
        prefixes = tuple(x for x in exclude if x.endswith("::"))
        names = {x for x in exclude if not x.endswith("::")}
        return {a for a, n in self.name.items() if n in names or n.startswith(prefixes) or STD_FAILURE.match(n)}

    def components(self, root, skip):
        """The strongly connected components reachable from `root`, each
        after every component it reaches (Tarjan's order; iterative)."""
        succ = {}

        def out(v):
            if v not in succ:
                succ[v] = sorted(t for t in self.callees[v] if t not in skip)
            return succ[v]

        index, low, on, stack, comps = {}, {}, set(), [], []
        index[root] = low[root] = 0
        stack.append(root)
        on.add(root)
        work = [(root, iter(out(root)))]
        while work:
            v, it = work[-1]
            for w in it:
                if w not in index:
                    index[w] = low[w] = len(index)
                    stack.append(w)
                    on.add(w)
                    work.append((w, iter(out(w))))
                    break
                if w in on:
                    low[v] = min(low[v], index[w])
            else:
                work.pop()
                if work:
                    u = work[-1][0]
                    low[u] = min(low[u], low[v])
                if low[v] == index[v]:
                    comp = []
                    while True:
                        w = stack.pop()
                        on.discard(w)
                        comp.append(w)
                        if w == v:
                            break
                    comps.append(sorted(comp))
        return comps, succ

    def recursive(self, comp, succ):
        return len(comp) > 1 or comp[0] in succ[comp[0]]

    def heaviest_cycle(self, comp, succ):
        """The largest sum of frames around a simple cycle of `comp` (the
        sum of all its frames when there are too many to try)."""
        best, steps = 0, 0
        for i, s in enumerate(comp):
            allowed = set(comp[i:])
            work = [(s, self.frame[s], {s})]
            while work:
                u, acc, seen = work.pop()
                steps += 1
                if steps > SEARCH_CAP:
                    return sum(self.frame[a] for a in comp)
                for t in succ[u]:
                    if t == s:
                        best = max(best, acc)
                    elif t in allowed and t not in seen:
                        work.append((t, acc + self.frame[t], seen | {t}))
        return best

    def worst(self, root, exclude):
        """(bytes, path) of the deepest path from `root`, each recursion
        counted one level ([`Self::bound`] without stated depths)."""
        total, path, _ = self.bound(root, exclude, None)
        return total, path

    def stated(self, comp, succ, allow):
        """(depth, extra bytes, why not) of recursion `comp` from `allow`,
        (function, depth, in, alone) lines in order ([`load_recursions`]):
        the largest depth stated for it (None: unbounded, `why` says so) and
        what its stated functions' levels add to a simple path through it."""
        names = {}
        for a in comp:
            names.setdefault(self.name[a], []).append(a)
        held = [(f, d, w) for f, d, w, alone in allow if f in names and (w is None or w in names) and (not alone or len(comp) == 1)]
        # A line with `in=` that holds stands for the function's others.
        held = [(f, d, w) for f, d, w in held if w is not None or not any(g == f and v is not None for g, _, v in held)]
        if not held:
            return None, 0, None
        cut, extra, before = set(), 0, set()
        for f, _, _ in held:
            cut.update(names[f])
        left = self.cycle_avoiding(comp, succ, cut)
        if left:
            return None, 0, "a cycle through none of the functions its lines name: " + " -> ".join(self.name[a][:80] for a in left)
        for f, d, _ in held:
            if f in before:
                continue
            levels = max(dd for ff, dd, _ in held if ff == f)
            for a in names[f]:
                # Calls to itself (all the cycles left through it): the
                # first of them is on the simple path.
                own = all(t not in comp or t in before or t == a for t in succ[a])
                extra += (levels - 1 if own else levels) * self.cycle_through(a, comp, succ, before)
            before.add(f)
            before.update(names[f])
        return max(d for _, d, _ in held), extra, None

    def cycle_through(self, v, comp, succ, avoid):
        """The largest sum of frames around a simple cycle of `comp` through
        `v` and none of `avoid` (the sum of their frames when there are too
        many to try)."""
        members = set(comp) - set(avoid)
        best, steps = 0, 0
        work = [(v, self.frame[v], {v})]
        while work:
            u, acc, seen = work.pop()
            steps += 1
            if steps > SEARCH_CAP:
                return sum(self.frame[a] for a in members)
            for t in succ[u]:
                if t == v:
                    best = max(best, acc)
                elif t in members and t not in seen:
                    work.append((t, acc + self.frame[t], seen | {t}))
        return best

    def cycle_avoiding(self, comp, succ, cut):
        """A cycle of `comp` through none of `cut` (its functions in order),
        or None."""
        members = set(comp) - set(cut)
        state = {}
        for s in sorted(members):
            if s in state:
                continue
            path, work = [s], [iter(sorted(t for t in succ[s] if t in members))]
            state[s] = 1
            while work:
                for t in work[-1]:
                    if state.get(t) == 1:
                        return path[path.index(t):]
                    if t not in state:
                        state[t] = 1
                        path.append(t)
                        work.append(iter(sorted(x for x in succ[t] if x in members)))
                        break
                else:
                    state[path.pop()] = 2
                    work.pop()
        return None

    def bound(self, root, exclude, allow):
        """(bytes, path, recursions) of the deepest path from `root`,
        independent of the order the calls are tried in. A recursion (a
        strongly connected component) counts every simple path through it,
        plus the levels its lines state ([`Self::stated`]; `allow`:
        (function, depth, in, alone) lines in order). `recursions`:
        (functions, depth or None when unbounded, heaviest cycle, why
        unbounded, bytes its levels add) of every recursion reachable;
        `allow` None: depth 1 for all."""
        skip = self.skipped(exclude)
        comps, succ = self.components(root, skip)
        best, recursions = {}, []
        for comp in comps:
            members = set(comp)

            def leave(u):
                w = max(((best[t][0], t) for t in succ[u] if t not in members), default=(0, None))
                return w[0], (best[w[1]][1] if w[1] is not None else ())

            if not self.recursive(comp, succ):
                v = comp[0]
                w, tail = leave(v)
                best[v] = (self.frame[v] + w, (v,) + tail)
                continue
            cycle = self.heaviest_cycle(comp, succ)
            depth, extra, why = (1, 0, None) if allow is None else self.stated(comp, succ, allow)
            recursions.append((comp, depth, cycle, why, extra))
            exits = {u: leave(u) for u in comp}
            for v in comp:
                found, steps = (0, ()), 0
                work = [(v, self.frame[v], (v,))]
                while work:
                    u, acc, path = work.pop()
                    steps += 1
                    if steps > SEARCH_CAP:
                        # Too many paths to try: every frame of it.
                        u = max(comp, key=lambda x: exits[x][0])
                        found = (sum(self.frame[a] for a in comp) + exits[u][0], (v,) + exits[u][1])
                        break
                    w, tail = exits[u]
                    if acc + w > found[0]:
                        found = (acc + w, path + tail)
                    for t in succ[u]:
                        if t in members and t not in path:
                            work.append((t, acc + self.frame[t], path + (t,)))
                best[v] = (found[0] + extra, found[1])
        total, path = best[root]
        return total, list(path), recursions


# Paths tried through one recursion before falling back to the sum of its
# frames (a bound, not a path).
SEARCH_CAP = 200_000


def relocations(elf):
    """Where the ELF file `elf` (its bytes) has the address of a symbol: the
    places of the R_XTENSA_32 relocations `--emit-relocs` keeps for the
    loaded sections. Empty: linked without it."""
    table, (entsize, count) = struct.unpack_from("<I", elf, 32)[0], struct.unpack_from("<2H", elf, 46)
    headers = [struct.unpack_from("<10I", elf, table + i * entsize) for i in range(count)]
    out = set()
    for _, kind, _, _, offset, size, _, info, _, _ in headers:
        if kind == 4 and headers[info][2] & 2:  # SHT_RELA of an SHF_ALLOC section
            out.update(place for place, what, _ in struct.iter_unpack("<IIi", elf[offset:offset + size]) if what & 0xFF == 1)
    return out


def disassemble(objdump, elf, stats=None):
    """The disassembly's lines and the functions' sizes ([`symbol_sizes`]),
    each function decoded in step again after its alignment fill
    ([`resync`]; `stats`: a dict that gets its counts)."""
    objcopy = objdump[: -len("objdump")] + "objcopy" if objdump.endswith("objdump") else "objcopy"
    with tempfile.TemporaryDirectory() as d:
        plain = os.path.join(d, "code.elf")
        subprocess.run([objcopy, "-R", ".xt.prop", "-R", ".xt.lit", elf, plain], check=True)
        out = subprocess.run([objdump, "-d", "-C", plain], check=True, capture_output=True, text=True).stdout
        syms = subprocess.run([objdump, "-t", plain], check=True, capture_output=True, text=True).stdout
        sizes = symbol_sizes(syms.splitlines())

        def decode(start, stop):
            r = subprocess.run([objdump, "-d", "-C", f"--start-address=0x{start:x}", f"--stop-address=0x{stop:x}", plain],
                               check=True, capture_output=True, text=True)
            return r.stdout.splitlines()

        lines = resync(out.splitlines(), sizes, decode, stats)
    return lines, sizes


# An instruction's address, bytes and mnemonic; a branch's target in the
# function itself (`<name+0x…>`).
RAW = re.compile(r"^\s*([0-9a-f]+):\t([0-9a-f]+)\s*\t(\S+)")
INNER = re.compile(r"([0-9a-f]{8}) <(.+)\+0x[0-9a-f]+>$")
# What only a branch reaches after it: the alignment fill before a branch
# target follows one of these.
STOP = {"ret", "ret.n", "retw", "retw.n", "j", "jx", "rfe", "rfde", "rfi", "rfwo", "rfwu", "ill", "ill.n"}


def resync(lines, sizes, decode, stats=None, jobs=8):
    """`lines` with each function decoded in step again where objdump went
    out of step: the alignment fill after a return or jump (at most 3
    bytes before a branch target; no `.xt.prop` survives the link to say
    it is no code) decodes as instructions that swallow the target's
    first bytes, and what follows decodes as garbage until the two meet
    again: calls there unseen, garbage `call`s and `l32r`s seen. For each
    branch target that is no decoded instruction's start and follows such a
    stop by 1-3 zero bytes (the fill), `decode(start, stop)` (objdump from
    the target) replaces the fill and the garbage up to where the decodings
    meet; again until every such target is an instruction's start. Another
    target (inside garbage itself, data, or after bytes that are no fill)
    is left as it is: decoded again it would override a correct decoding."""
    funcs, cur = [], None
    for line in lines:
        m = FN.match(line)
        if m:
            cur = [line, int(m.group(1), 16), m.group(2), []]
            funcs.append(cur)
        elif cur is not None and RAW.match(line):
            cur[3].append(line)
    for i, f in enumerate(funcs):
        nxt = funcs[i + 1][1] if i + 1 < len(funcs) else f[1] + 0x100000
        f.append(f[1] + sizes[f[1]] if sizes.get(f[1]) else nxt)

    def parse(body, name):
        """Address -> (length, mnemonic, line, target in the function, its
        bytes in memory order: objdump prints them the other way round)."""
        out = {}
        for line in body:
            m = RAW.match(line)
            if m:
                t = INNER.search(line)
                out[int(m.group(1), 16)] = (len(m.group(2)) // 2, m.group(3), line,
                                            int(t.group(1), 16) if t and t.group(2) == name else None,
                                            bytes.fromhex(m.group(2))[::-1])
        return out

    def fill(insns, stop, t):
        """Whether the bytes from `stop` (where a stop ends) to the target
        `t` are alignment fill: zeros, at most 3, decoded as the start of
        an instruction that runs past `t`, maybe after zero bytes objdump
        printed on their own (`.byte 00`)."""
        if not 0 < t - stop < 4:
            return False
        a = stop
        while a < t:
            x = insns.get(a)
            if x is None or any(x[4][: t - a]):
                return False
            if a + x[0] > t:
                return True
            a += x[0]
        return False

    def fix(f):
        _, start, name, body, end = f
        insns = parse(body, name)
        tried, fixed = set(), 0
        while True:
            targets = sorted({x[3] for x in insns.values() if x[3] is not None and start < x[3] < end} - set(insns) - tried)
            todo = None
            for t in targets:
                stop = max((a + x[0] for a, x in insns.items() if x[1] in STOP and a + x[0] <= t), default=None)
                if stop is not None and fill(insns, stop, t):
                    todo = (t, stop)
                    break
            if todo is None:
                return [insns[a][2] for a in sorted(insns)], fixed
            t, stop = todo
            tried.add(t)
            new = parse(decode(t, end), name)
            meet = next((a for a in sorted(new) if a != t and a in insns), end)
            for a in [a for a in insns if stop <= a < meet]:
                del insns[a]
            insns.update((a, x) for a, x in new.items() if a < meet)
            fixed += 1

    def bad(f):
        _, start, name, body, end = f
        insns = parse(body, name)
        return any(x[3] is not None and start < x[3] < end and x[3] not in insns for x in insns.values())

    todo = [f for f in funcs if bad(f)]
    from concurrent.futures import ThreadPoolExecutor
    with ThreadPoolExecutor(max_workers=jobs) as pool:
        done = dict(zip((id(f) for f in todo), pool.map(fix, todo)))
    out = []
    for f in funcs:
        body, n = done.get(id(f), (f[3], 0))
        if stats is not None and n:
            stats["functions"] = stats.get("functions", 0) + 1
            stats["targets"] = stats.get("targets", 0) + n
        out.append(f[0])
        out.extend(body)
    return out


def symbol_sizes(lines):
    """Function start address -> size from `objdump -t` (the largest of
    the symbols at an address; 0, unknown, is left out)."""
    sizes = {}
    for line in lines:
        m = SYM.match(line)
        if m and int(m.group(2), 16):
            a = int(m.group(1), 16)
            sizes[a] = max(sizes.get(a, 0), int(m.group(2), 16))
    return sizes


def apply_dyn(g, dyn, dyn_if):
    """Adds the `--dyn` edges (each required) and the `--dyn-if` ones
    (required when their condition holds, at least one condition must).
    0, or 2 when a caller is missing or a required pattern matches no
    closure: the pattern no longer matches the code, and the check would
    pass without the path it stands for (one pattern per backend: an image
    with two backends has two closures, and one matching must not hide the
    other's)."""
    specs = [(None, d) for d in dyn] + [(when, d) for when, d in dyn_if]
    held = 0
    for when, d in specs:
        caller, _, pattern = d.partition("=")
        if when is not None:
            if not any(when in n for n in g.name.values()):
                print(f"dyn: {pattern}: not in this image (no function with {when!r})")
                continue
            held += 1
        if not g.find(caller):
            print(f"--dyn: caller {caller} not in the ELF (inlined? mark it #[inline(never)])")
            return 2
        shims = g.add_dyn(caller, pattern)
        print(f"dyn: {caller} -> {len(shims)} closure(s) loading {pattern}: " + ", ".join(f"{s:08x} ({g.frame[s]} B)" for s in shims))
        if not shims:
            why = f" although the image has {when!r}" if when is not None else ""
            print(f"--dyn: no closure loads {pattern}{why}: the pattern no longer matches the code")
            return 2
    if dyn_if and not held:
        print("--dyn-if: none of the conditions holds (" + ", ".join(repr(w) for w, _ in dyn_if) + "): renamed code?")
        return 2
    return 0


def load_edges(path):
    """The `CALLER=PATTERN` lines of an edge file (`#` starts a comment
    line; blank lines are skipped)."""
    with open(path) as f:
        lines = [line.strip() for line in f]
    out = [line for line in lines if line and not line.startswith("#")]
    for line in out:
        if "=" not in line:
            raise SystemExit(f"{path}: CALLER=PATTERN, not {line!r}")
    return out


def apply_edges(g, edges):
    """Adds the `--edge` calls (through a trait object or a function
    pointer): 0, or 2 when a caller is missing or a pattern matches no
    function (renamed code: the check would pass without the path). The
    caller is a function's exact name, or a C function's GCC clones of it
    (`httpd_send_all$isra$0`)."""
    for e in edges:
        caller, _, pattern = e.partition("=")
        callers = g.find(caller) or [a for a, n in g.name.items() if n.startswith(caller + "$")]
        if pattern.startswith("+") and pattern[1:].isdigit():
            # An allowance: what CALLER calls that has no disassembly (ROM).
            if not callers:
                print(f"--edge {e}: caller not in the ELF (inlined? mark it #[inline(never)])")
                return 2
            a = max(g.name) + 4
            g.name[a], g.frame[a], g.callees[a], g.loads[a] = f"[{pattern[1:]} B allowed for what {caller} calls unseen]", int(pattern[1:]), set(), set()
            g.by_name.setdefault(g.name[a], []).append(a)
            for c in callers:
                g.callees[c].add(a)
            print(f"edge: {caller} -> {pattern[1:]} B allowed")
            continue
        if pattern.startswith("-"):
            gone = set(g.find(pattern[1:]))
            if not callers or any(not g.callees[c] & gone for c in callers):
                print(f"--edge {e}: " + ("caller not in the ELF" if not callers else "it makes no such call") + ": remove the line")
                return 2
            for c in callers:
                g.callees[c] -= gone
            print(f"edge: {caller} -> {pattern[1:]} left out")
            continue
        callees = [a for a, n in g.name.items() if pattern in n]
        if not callers or not callees:
            print(f"--edge {e}: " + ("caller not in the ELF (inlined? mark it #[inline(never)])" if not callers else "no function matches"))
            return 2
        for c in callers:
            g.callees[c].update(callees)
        print(f"edge: {caller} -> {len(callees)} function(s) with {pattern}")
    return 0


def parse_task(spec):
    try:
        name, rest = spec.split("=", 1)
        size, root = rest.split(":", 1)
        reserve = None
        if "/" in size:
            size, reserve = size.split("/", 1)
        return name, int(size, 0), (int(reserve, 0) if reserve is not None else None), root
    except ValueError:
        raise argparse.ArgumentTypeError(f"--task NAME=SIZE[/RESERVE]:ROOT, not {spec!r}")


def conditional_tasks(g, task_if):
    """The `--task-if` tasks whose condition holds in this image (a
    function's name contains it); the others are named and skipped."""
    tasks = []
    for when, task in task_if:
        if any(when in n for n in g.name.values()):
            tasks.append(task)
        else:
            print(f"{task[0]}: not in this image (no function with {when!r})")
    return tasks


def load_recursions(path):
    """(function, depth, tasks, in, alone) of each line of a recursion file:
    `DEPTH FUNCTION [alone] [in=FUNCTION] [@TASK,TASK]`, exact function
    names (`#` starts a comment line; blank lines are skipped). `alone`: for
    the function calling itself only (a generic one, whose name other
    recursions may have); `in=`: for a recursion that also has that
    function only; `@`: for the named tasks only."""
    out = []
    with open(path) as f:
        for n, line in enumerate(f, 1):
            line = line.strip()
            if not line or line.startswith("#"):
                continue
            depth, _, rest = line.partition(" ")
            rest = rest.strip()
            tasks = within = None
            if " @" in rest:
                rest, _, names = rest.rpartition(" @")
                tasks = {t.strip() for t in names.split(",") if t.strip()}
            if " in=" in rest:
                rest, _, within = rest.rpartition(" in=")
                within = within.strip()
            alone = rest.endswith(" alone")
            if alone:
                rest = rest[: -len(" alone")]
            if not depth.isdigit() or int(depth) < 1 or not rest.strip() or within == "":
                raise SystemExit(f"{path}:{n}: DEPTH FUNCTION [alone] [in=FUNCTION] [@TASK,…], not {line!r}")
            out.append((rest.strip(), int(depth), tasks, within, alone))
    return out


def check(g, tasks, reserve, exclude, show, allow=(), report=False):
    """Each task's bound against its budget. Every recursion reachable
    from a task's root needs a stated depth (`allow`: (function, depth,
    tasks, in) lines, [`load_recursions`]); one without fails the task.
    `report`: every recursion reachable, with all its functions."""
    ok, missing = True, False
    for name, size, own_reserve, root in tasks:
        addrs = g.find(root)
        if not addrs:
            print(f"{name}: root {root} not in the ELF (inlined? mark it #[inline(never)])")
            missing = True
            continue
        budget = size - (reserve if own_reserve is None else own_reserve)
        mine = [(f, d, w, alone) for f, d, t, w, alone in allow if t is None or name in t]
        results = [g.bound(a, exclude, mine) for a in addrs]
        total, path, _ = max(results, key=lambda r: r[0])
        recursions = {tuple(c): (d, w, why, x) for r in results for c, d, w, why, x in r[2]}
        unbounded = [(c, w, why) for c, (d, w, why, _) in recursions.items() if d is None]
        verdict = "ok" if total <= budget and not unbounded else "TOO DEEP" if total > budget else "UNBOUNDED RECURSION"
        print(f"{name}: worst path {total} B, budget {budget} B ({size} B stack less {size - budget} B reserve): {verdict}")
        for c, w, why in unbounded:
            print(f"  recursion with {why or 'no stated depth'} (cycle up to {w} B): " + " / ".join(g.name[a][:90] for a in c[:6]) + (f" / … {len(c) - 6} more" if len(c) > 6 else ""))
        on_path = set(path)
        for c, (d, w, _, x) in sorted(recursions.items(), key=lambda x: -x[1][3]):
            if d is not None and x and on_path & set(c):
                print(f"  recursion up to {d} deep adds {x} B: {g.name[c[0]][:120]}" + (f" (+{len(c) - 1})" if len(c) > 1 else ""))
        if report:
            for c, (d, w, _, _) in recursions.items():
                print(f"  recursion: depth {d}, cycle up to {w} B, {len(c)} function(s):")
                for n in sorted({g.name[a] for a in c}):
                    print(f"    {n}")
        acc = 0
        for a in path[:show]:
            acc += g.frame[a]
            print(f"  {g.frame[a]:6d} {acc:7d}  {g.name[a][:150]}")
        if len(path) > show:
            print(f"  … {len(path) - show} more")
        ok = ok and total <= budget and not unbounded
    return 2 if missing else (0 if ok else 1)


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    p.add_argument("objdump")
    p.add_argument("elf")
    p.add_argument("--task", action="append", type=parse_task, default=[], metavar="NAME=SIZE[/RESERVE]:ROOT")
    p.add_argument("--task-if", action="append", default=[], nargs=2, metavar=("WHEN", "NAME=SIZE[/RESERVE]:ROOT"),
                   help="as --task, checked when a function's name contains WHEN (a backend in the image)")
    p.add_argument("--edge", action="append", default=[], metavar="CALLER=PATTERN",
                   help="calls through a trait object or a function pointer: CALLER to every function whose name "
                        "contains PATTERN (each must match)")
    p.add_argument("--edges", metavar="FILE", help="more --edge, `CALLER=PATTERN` per line")
    p.add_argument("--dyn", action="append", default=[], metavar="CALLER=PATTERN",
                   help="calls through a vtable: CALLER to the closures loading PATTERN (each must match)")
    p.add_argument("--dyn-if", action="append", default=[], nargs=2, metavar=("WHEN", "CALLER=PATTERN"),
                   help="as --dyn, required when a function's name contains WHEN (a backend in the image), "
                        "skipped otherwise; at least one WHEN must hold")
    p.add_argument("--recursion", action="append", default=[], metavar="DEPTH:FUNCTION",
                   help="a recursion's stated depth: FUNCTION (its exact name) is active at most DEPTH times at once")
    p.add_argument("--recursions", metavar="FILE", help="stated recursion depths, `DEPTH FUNCTION [alone] [in=FUNCTION] [@TASK,…]` per line")
    p.add_argument("--report-recursions", action="store_true", help="list every recursion reachable from each task, all its functions")
    p.add_argument("--reserve", type=int, default=1024, help="bytes of each stack not for frames (default 1024)")
    p.add_argument("--exclude", action="append", default=[], help="also not followed (a function's name, or a path prefix ending in ::)")
    p.add_argument("--show", type=int, default=30, help="path entries shown")
    p.add_argument("--frames", type=int, default=0, help="also list the N largest frames")
    a = p.parse_args(argv)
    stats = {}
    with open(a.elf, "rb") as f:
        relocated = relocations(f.read())
    if not relocated:
        print(f"{a.elf} has no relocations: link it with --emit-relocs (its crate's build.rs), a loaded word may be a number or a function's address")
        return 2
    lines, sizes = disassemble(a.objdump, a.elf, stats)
    print(f"resync: {stats.get('targets', 0)} branch target(s) in {stats.get('functions', 0)} function(s) decoded again after alignment fill")
    try:
        g = Graph.parse(lines, sizes, relocated)
    except NoRelocation as e:
        print(e)
        return 2
    rc = apply_dyn(g, a.dyn, a.dyn_if) or apply_edges(g, a.edge + (load_edges(a.edges) if a.edges else []))
    if rc:
        return rc
    if a.frames:
        print(f"largest frames:")
        for f, n in sorted(((g.frame[x], g.name[x]) for x in g.name), reverse=True)[: a.frames]:
            print(f"  {f:6d}  {n[:150]}")
    tasks = a.task + conditional_tasks(g, [(when, parse_task(t)) for when, t in a.task_if])
    allow = load_recursions(a.recursions) if a.recursions else []
    for r in a.recursion:
        depth, _, function = r.partition(":")
        allow.append((function, int(depth), None, None, False))
    return check(g, tasks, a.reserve, DEFAULT_EXCLUDE + tuple(a.exclude), a.show, allow, a.report_recursions)


if __name__ == "__main__":
    sys.exit(main())
