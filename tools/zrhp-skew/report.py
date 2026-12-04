#!/usr/bin/env python3
"""Render a ZRHP version-skew report (crates/hub-ncp/tests/zrhp_skew.rs) as Markdown.

    tools/zrhp-skew/report.py target/zrhp-skew/report.json >>"$GITHUB_STEP_SUMMARY"
    tools/zrhp-skew/report.py --summary target/zrhp-skew/report.json   # one line per NCP (JSON)

A scenario that did not run is shown as such, never as passed.
"""

from __future__ import annotations

import argparse
import json
from pathlib import Path
import sys

MARK = {"pass": "✅ pass", "fail": "❌ fail", "not run": "⚠️ not run"}
CAPS = ("child_poll_events", "route_record_events", "install_keys")


def column(ncp: dict) -> str:
    rev = (ncp.get("rev") or "")[:8]
    label = ncp["label"] if ncp["label"].startswith("ncp-v") else f"{ncp['label']} @{rev}"
    return f"{label} ({ncp.get('role') or 'NCP'})"


def outcome(ncp: dict, scenario: str) -> dict:
    return next((s for s in ncp.get("scenarios", []) if s["scenario"] == scenario),
                {"result": "not run", "detail": "not in the report"})


def verdict(ncp: dict, scenarios: list[str]) -> str:
    """`passed` (every scenario passed), `failed` (one failed) or `incomplete` (one did not run)."""
    results = [outcome(ncp, s)["result"] for s in scenarios]
    if "fail" in results:
        return "failed"
    if "not run" in results:
        return "incomplete"
    return "passed"


def render(report: dict) -> str:
    ncps = report.get("ncps") or []
    scenarios = report.get("scenarios") or []
    commit = (report.get("hub_commit") or "unknown")[:12]
    out = [f"### ZRHP version skew: hub host {commit} against {len(ncps)} zigbee-rs NCP revision(s)", ""]
    if not ncps:
        return "\n".join(out + ["⚠️ No NCP ran: the suite did not run.", ""])
    out += ["| Scenario | " + " | ".join(column(n) for n in ncps) + " |",
            "|---|" + "---|" * len(ncps)]
    for scenario in scenarios:
        out.append(f"| {scenario} | " + " | ".join(MARK.get(outcome(n, scenario)["result"], "?") for n in ncps) + " |")
    out.append("| **verdict** | " + " | ".join(f"**{verdict(n, scenarios)}**" for n in ncps) + " |")
    out += ["", "| Negotiated | " + " | ".join(n["label"] for n in ncps) + " |", "|---|" + "---|" * len(ncps)]
    facts = [n.get("facts") or {} for n in ncps]
    for key in ("fw", "protocol", "ncp_caps", "host_caps"):
        out.append(f"| {key} | " + " | ".join(f"`{f.get(key, '—')}`" for f in facts) + " |")
    for cap in CAPS:
        out.append(f"| {cap} | " + " | ".join(
            {True: "yes", False: "no"}.get((f.get("caps") or {}).get(cap), "—") for f in facts) + " |")
    out += ["", "<details><summary>Details</summary>", ""]
    for n in ncps:
        out.append(f"**{column(n)}**, {n.get('seconds', '?')} s, NCP log `{n.get('log') or '—'}`")
        out.append("")
        for s in n.get("scenarios", []):
            out.append(f"- {s['scenario']}: {s['result']}: {s.get('detail', '')}")
        out.append("")
    out += ["</details>", ""]
    return "\n".join(out)


def summary(report: dict) -> list[dict]:
    scenarios = report.get("scenarios") or []
    return [{"label": n["label"], "rev": n.get("rev"), "role": n.get("role"), "verdict": verdict(n, scenarios),
             "caps": (n.get("facts") or {}).get("caps", {})} for n in report.get("ncps") or []]


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("report")
    parser.add_argument("--summary", action="store_true", help="print the verdict per NCP as JSON")
    args = parser.parse_args()
    path = Path(args.report)
    if not path.is_file():
        # The test never wrote one: it did not get to run.
        print("### ZRHP version skew\n\n⚠️ No report: the suite did not run.\n")
        sys.exit(0 if not args.summary else 1)
    report = json.loads(path.read_text())
    print(json.dumps(summary(report), indent=2) if args.summary else render(report))


if __name__ == "__main__":
    main()
