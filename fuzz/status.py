#!/usr/bin/env python3
"""Fuzz status of a fuzz.yml run: which targets ran clean, which crashed and
which did not run (toolchain or cargo-fuzz install failed, the targets did not
build, the run was cancelled), so a skipped run is never read as a clean one.

    fuzz/status.py record --job smoke [--targets "a b"] --setup OUTCOME --build OUTCOME --run OUTCOME \\
        [--results results.txt] --seconds 20 --out fuzz-status/smoke.json
    fuzz/status.py merge fuzz-status/*.json [--selected "a b"] --out fuzz-status.json [--markdown summary.md]

`record`: the step outcomes of one job (success, failure, cancelled, skipped);
`--results` has a line `<target> clean|crash` per target the job got through
(the smoke job: `--targets` it was given, default every target), else
`--target` names the job's one target. `merge`: one status for the run,
`overall` = `clean` (every target ran clean), `crashed` (one crashed),
`did not run` (none ran) or `partial` (some did not run). A pull request's
`--selected` targets (the ones its changes reach, tools/ci-changes.py fuzz)
are the only ones expected: the others are `not selected`, and none
selected is `not needed`.
"""

from __future__ import annotations

import argparse
import json
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
SCHEMA = 1


def targets() -> list[str]:
    return sorted(p.stem for p in (HERE / "fuzz_targets").glob("*.rs"))


def record(args: argparse.Namespace) -> dict:
    wanted = [args.target] if args.target else args.targets.split() if getattr(args, "targets", None) is not None else targets()
    results: dict[str, str] = {}
    if args.results and Path(args.results).is_file():
        for line in Path(args.results).read_text().splitlines():
            name, _, state = line.partition(" ")
            if name in wanted and state in ("clean", "crash"):
                results[name] = state
    if args.setup != "success":
        why = "the nightly toolchain or cargo-fuzz could not be installed"
    elif args.build != "success":
        why = "the fuzz targets did not build"
    else:
        why = "the run was cancelled or timed out"
        if args.target and args.run in ("success", "failure"):
            results[args.target] = "clean" if args.run == "success" else "crash"
    status = {}
    for t in wanted:
        if t in results:
            status[t] = {"state": results[t], "seconds": args.seconds}
        else:
            status[t] = {"state": "did not run", "why": why}
    return {"schema": SCHEMA, "job": args.job, "targets": status}


def overall(states: list[str]) -> str:
    if states and all(s == "not selected" for s in states):
        return "not needed"
    states = [s for s in states if s != "not selected"]
    if not states or all(s == "did not run" for s in states):
        return "did not run"
    if "crash" in states:
        return "crashed"
    if "did not run" in states:
        return "partial"
    return "clean"


def merge(paths: list[str], selected: list[str] | None = None) -> dict:
    merged: dict[str, dict] = {}
    for path in paths:
        data = json.loads(Path(path).read_text())
        for name, st in data["targets"].items():
            merged[name] = st
    for name in targets():
        if selected is not None and name not in selected:
            merged[name] = {"state": "not selected", "why": "the changes do not reach it"}
        merged.setdefault(name, {"state": "did not run", "why": "no job reported it"})
    states = [st["state"] for st in merged.values()]
    return {"schema": SCHEMA, "overall": overall(states),
            "counts": {k: states.count(k) for k in ("clean", "crash", "did not run", "not selected")},
            "targets": dict(sorted(merged.items()))}


def markdown(status: dict) -> str:
    mark = {"clean": "✅ clean", "crash": "❌ crash", "did not run": "⚠️ did not run", "not selected": "➖ not selected"}
    c = status["counts"]
    out = [f"### Fuzz: **{status['overall']}** ({c['clean']} clean, {c['crash']} crashed, "
           f"{c['did not run']} did not run, {c.get('not selected', 0)} not selected)", "",
           "| Target | Result |", "|---|---|"]
    for name, st in status["targets"].items():
        detail = f" ({st['seconds']} s)" if st.get("seconds") else f": {st['why']}" if st.get("why") else ""
        out.append(f"| {name} | {mark[st['state']]}{detail} |")
    return "\n".join(out) + "\n"


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="cmd", required=True)
    r = sub.add_parser("record")
    r.add_argument("--job", required=True)
    r.add_argument("--target")
    r.add_argument("--targets", help="the targets the job was given, space-separated (default every target)")
    r.add_argument("--setup", required=True)
    r.add_argument("--build", default="skipped")
    r.add_argument("--run", default="skipped")
    r.add_argument("--results")
    r.add_argument("--seconds", type=int, default=0)
    r.add_argument("--out", required=True)
    m = sub.add_parser("merge")
    m.add_argument("paths", nargs="*")
    m.add_argument("--selected", help="a pull request's targets, space-separated (the others: not selected)")
    m.add_argument("--out", required=True)
    m.add_argument("--markdown")
    args = parser.parse_args()
    if args.cmd == "record":
        data = record(args)
    else:
        data = merge(args.paths, args.selected.split() if args.selected is not None else None)
        if args.markdown:
            Path(args.markdown).write_text(markdown(data))
    Path(args.out).parent.mkdir(parents=True, exist_ok=True)
    Path(args.out).write_text(json.dumps(data, indent=2) + "\n")
    if args.cmd == "merge":
        print(data["overall"])


if __name__ == "__main__":
    sys.exit(main())
