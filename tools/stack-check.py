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
followed), it counts as called. Not followed: `pthread_task_func` (a thread's entry: it runs on the new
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
`--edge CALLER=PATTERN` adds the other calls through a trait object:
edges from CALLER to every function whose name contains PATTERN (the
trait's implementations; each must match). `--task-if WHEN
NAME=SIZE:ROOT` checks a task only when a function's name contains WHEN
(a backend's worker thread in an image with that backend).

A recursion (a strongly connected component of the graph) needs a stated
depth: `--recursions FILE` (`DEPTH PATTERN [cycle=PATTERN] [@TASK,…]` per
line, tools/stack-recursion.txt) or `--recursion DEPTH:PATTERN`; one
reachable from a task's root that no line names fails the task. The bound
takes every simple path through a recursion (the deepest, whatever order
the calls are tried in) and adds its heaviest cycle once for each level
beyond the first; a `cycle=` line adds the levels of the cycle through the
functions it names only (a B-tree's own levels inside the nesting).

objdump prints some functions undecoded, as data, following the ELF's
`.xt.prop` table (0.5.0's `Backend::ezsp` among them): the ELF is copied
without `.xt.prop` and `.xt.lit` first (`objcopy`, found next to objdump).
Without it objdump also decodes the data in the text section as
instructions, under the symbol before it; a function's instructions end
where its symbol's size (the ELF symbol table) does. (A table of `f64`
constants after a `hub_ncp::driver::Client::call` decoded to a `call4`
landing exactly on `zrh_gateway::hub::start_thread`: an edge from the
console's path into the hub's start.)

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
import subprocess
import sys
import tempfile

FN = re.compile(r"^([0-9a-f]{8}) <(.+)>:$")
# A function in `objdump -t`: address, size (flags and section between).
SYM = re.compile(r"^([0-9a-f]{8}) .{6}F \S+\t([0-9a-f]{8}) ")
ADDR = re.compile(r"^\s*([0-9a-f]+):")
ENTRY = re.compile(r"\tentry\ta1, (0x[0-9a-f]+|\d+)$")
CALL = re.compile(r"\tcall(?:0|4|8|12)\t([0-9a-f]{8}) <(.+)>$")
L32R = re.compile(r"\tl32r\ta\d+, [0-9a-f]{8} <.*> \(([0-9a-f]{8}) <(.+)>\)$")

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


class Graph:
    """Functions of a disassembly: frame (`entry` size) and callees."""

    def __init__(self):
        self.frame = {}
        self.name = {}
        self.callees = {}
        self.loads = {}
        self.by_name = {}

    @classmethod
    def parse(cls, lines, sizes=None):
        """`sizes`: function start address -> its symbol's size; the lines
        past it (data decoded as code) are not the function's."""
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
            g.callees[a], g.loads[a] = g._edges(a, body)
        # Only edges to known functions (ROM ones have no disassembly).
        for a in g.callees:
            g.callees[a] = {t for t in g.callees[a] if t in g.name}
            g.loads[a] = {t for t in g.loads[a] if t in g.name}
        return g

    def _edges(self, a, body):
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
            if m and "+" not in m.group(2):
                t = int(m.group(1), 16)
                if CODE_LO <= t < CODE_HI:
                    u = pointer_use(insns, i, args[0])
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

    def heaviest_cycle(self, comp, succ, within=None):
        """The largest sum of frames around a simple cycle of `comp` (of its
        functions in `within` only, when given; the sum of all their frames
        when there are too many to try)."""
        comp = [a for a in comp if within is None or a in within]
        members = set(comp)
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
                    elif t in allowed and t in members and t not in seen:
                        work.append((t, acc + self.frame[t], seen | {t}))
        return best

    def worst(self, root, exclude):
        """(bytes, path) of the deepest path from `root`, each recursion
        counted one level ([`Self::bound`] without stated depths)."""
        total, path, _ = self.bound(root, exclude, None)
        return total, path

    def bound(self, root, exclude, allow):
        """(bytes, path, recursions) of the deepest path from `root`,
        independent of the order the calls are tried in. A recursion (a
        strongly connected component) counts every simple path through it,
        plus its heaviest cycle once for each level beyond the first that
        its stated depth allows: `allow`, (pattern, depth) pairs, the
        largest depth of those whose pattern a function of it contains.
        `recursions`: (functions, depth or None when no pattern matched,
        heaviest cycle) of every recursion reachable; `allow` None: depth 1
        for all."""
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
            lines = [(p, d, c) for p, d, *c in allow or () if any(p in self.name[a] for a in comp)]
            depth = max((d for _, d, c in lines if not c or c[0] is None), default=1 if lines else None)
            recursions.append((comp, depth if allow is not None else 1, cycle))
            extra = ((depth or 1) - 1) * cycle
            # Lines that name their own cycle (`cycle=`): its levels besides.
            for _, d, c in lines:
                if c and c[0] is not None:
                    within = {a for a in comp if c[0] in self.name[a]}
                    extra += (d - 1) * self.heaviest_cycle(comp, succ, within)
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


def disassemble(objdump, elf):
    """The disassembly's lines and the functions' sizes ([`symbol_sizes`])."""
    objcopy = objdump[: -len("objdump")] + "objcopy" if objdump.endswith("objdump") else "objcopy"
    with tempfile.TemporaryDirectory() as d:
        plain = os.path.join(d, "code.elf")
        subprocess.run([objcopy, "-R", ".xt.prop", "-R", ".xt.lit", elf, plain], check=True)
        out = subprocess.run([objdump, "-d", "-C", plain], check=True, capture_output=True, text=True).stdout
        syms = subprocess.run([objdump, "-t", plain], check=True, capture_output=True, text=True).stdout
    return out.splitlines(), symbol_sizes(syms.splitlines())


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


def apply_edges(g, edges):
    """Adds the `--edge` calls (through a trait object): 0, or 2 when a
    caller is missing or a pattern matches no function (renamed code: the
    check would pass without the path)."""
    for e in edges:
        caller, _, pattern = e.partition("=")
        callers = g.find(caller)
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
    """(pattern, depth, tasks, cycle) of each line of a recursion file:
    `DEPTH PATTERN [cycle=PATTERN] [@TASK,TASK]` (`#` starts a comment
    line; blank lines are skipped). `cycle=`: the levels of the cycle
    through the functions whose names contain that pattern only, counted
    besides the recursion's own depth; `@`: for the named tasks only."""
    out = []
    with open(path) as f:
        for n, line in enumerate(f, 1):
            line = line.strip()
            if not line or line.startswith("#"):
                continue
            depth, _, rest = line.partition(" ")
            rest = rest.strip()
            tasks = cycle = None
            if " @" in rest:
                rest, _, names = rest.rpartition(" @")
                tasks = {t.strip() for t in names.split(",") if t.strip()}
            if " cycle=" in rest:
                rest, _, cycle = rest.rpartition(" cycle=")
            if not depth.isdigit() or int(depth) < 1 or not rest.strip():
                raise SystemExit(f"{path}:{n}: DEPTH PATTERN [cycle=PATTERN] [@TASK,…], not {line!r}")
            out.append((rest.strip(), int(depth), tasks, cycle))
    return out


def check(g, tasks, reserve, exclude, show, allow=()):
    """Each task's bound against its budget. Every recursion reachable
    from a task's root needs a stated depth (`allow`: (pattern, depth));
    one without fails the task."""
    ok, missing = True, False
    for name, size, own_reserve, root in tasks:
        addrs = g.find(root)
        if not addrs:
            print(f"{name}: root {root} not in the ELF (inlined? mark it #[inline(never)])")
            missing = True
            continue
        budget = size - (reserve if own_reserve is None else own_reserve)
        mine = [(p, d, c[1] if len(c) > 1 else None) for p, d, *c in allow if not c or c[0] is None or name in c[0]]
        results = [g.bound(a, exclude, mine) for a in addrs]
        total, path, _ = max(results, key=lambda r: r[0])
        recursions = {tuple(c): (d, w) for r in results for c, d, w in r[2]}
        unbounded = [(c, w) for c, (d, w) in recursions.items() if d is None]
        verdict = "ok" if total <= budget and not unbounded else "TOO DEEP" if total > budget else "UNBOUNDED RECURSION"
        print(f"{name}: worst path {total} B, budget {budget} B ({size} B stack less {size - budget} B reserve): {verdict}")
        for c, w in unbounded:
            print(f"  recursion with no stated depth (cycle up to {w} B): " + " / ".join(g.name[a][:90] for a in c[:6]) + (f" / … {len(c) - 6} more" if len(c) > 6 else ""))
        on_path = set(path)
        for c, (d, w) in sorted(recursions.items(), key=lambda x: -(x[1][0] or 1) * x[1][1]):
            if d is not None and d > 1 and on_path & set(c):
                print(f"  recursion {d} deep, {w} B a level: {g.name[c[0]][:120]}" + (f" (+{len(c) - 1})" if len(c) > 1 else ""))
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
                   help="calls through a trait object: CALLER to every function whose name contains PATTERN (each must match)")
    p.add_argument("--dyn", action="append", default=[], metavar="CALLER=PATTERN",
                   help="calls through a vtable: CALLER to the closures loading PATTERN (each must match)")
    p.add_argument("--dyn-if", action="append", default=[], nargs=2, metavar=("WHEN", "CALLER=PATTERN"),
                   help="as --dyn, required when a function's name contains WHEN (a backend in the image), "
                        "skipped otherwise; at least one WHEN must hold")
    p.add_argument("--recursion", action="append", default=[], metavar="DEPTH:PATTERN",
                   help="a recursion's stated depth: the one whose function names contain PATTERN")
    p.add_argument("--recursions", metavar="FILE", help="stated recursion depths, `DEPTH PATTERN [@TASK,…]` per line")
    p.add_argument("--reserve", type=int, default=1024, help="bytes of each stack not for frames (default 1024)")
    p.add_argument("--exclude", action="append", default=[], help="also not followed (a function's name, or a path prefix ending in ::)")
    p.add_argument("--show", type=int, default=30, help="path entries shown")
    p.add_argument("--frames", type=int, default=0, help="also list the N largest frames")
    a = p.parse_args(argv)
    lines, sizes = disassemble(a.objdump, a.elf)
    g = Graph.parse(lines, sizes)
    rc = apply_dyn(g, a.dyn, a.dyn_if) or apply_edges(g, a.edge)
    if rc:
        return rc
    if a.frames:
        print(f"largest frames:")
        for f, n in sorted(((g.frame[x], g.name[x]) for x in g.name), reverse=True)[: a.frames]:
            print(f"  {f:6d}  {n[:150]}")
    tasks = a.task + conditional_tasks(g, [(when, parse_task(t)) for when, t in a.task_if])
    allow = load_recursions(a.recursions) if a.recursions else []
    for r in a.recursion:
        depth, _, pattern = r.partition(":")
        allow.append((pattern, int(depth), None, None))
    return check(g, tasks, a.reserve, DEFAULT_EXCLUDE + tuple(a.exclude), a.show, allow)


if __name__ == "__main__":
    sys.exit(main())
