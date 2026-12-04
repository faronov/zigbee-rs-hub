#!/usr/bin/env python3
"""Release gates of a hub release: what ran for its commit, and how it ended.

* **ZRHP version skew** (ci.yml job, tools/zrhp-skew): the CI check of the
  commit: passed, failed, not finished, or did not run.
* **Fuzz** (fuzz.yml): the last nightly (or dispatched) run on main and its
  `fuzz-status` artifact (fuzz/status.py): clean, crashed, partial or did
  not run, and how old it is. A run without that artifact is `unknown`: a
  skipped run also ended green, so its success is not evidence.

    tools/release-gates.py --repo faronov/zigbee-rs-hub --commit SHA --out gates.json [--markdown gates.md]
    tools/release-gates.py ... --require skew --require fuzz   # fail unless those gates are ok

Needs `gh` with a token that reads checks and Actions artifacts (GH_TOKEN).
Without `--require` it only reports: hub-release.yml warns on each gate that
is not ok and puts them in the passport and the release notes.
"""

from __future__ import annotations

import argparse
import datetime
import io
import json
from pathlib import Path
import subprocess
import sys
import urllib.parse
import zipfile

SKEW_CHECK = "ZRHP version skew (host vs pinned zigbee-rs NCPs)"
FUZZ_WORKFLOW = "fuzz.yml"
FUZZ_ARTIFACT = "fuzz-status"
FUZZ_MAX_AGE_DAYS = 7


class GateError(Exception):
    pass


def gh(path: str, *, raw: bool = False):
    out = subprocess.run(["gh", "api", "-H", "Accept: application/vnd.github+json", path],
                         check=False, capture_output=True)
    if out.returncode != 0:
        raise GateError(f"gh api {path}: {out.stderr.decode(errors='replace').strip()}")
    return out.stdout if raw else json.loads(out.stdout)


def skew_gate(repo: str, commit: str, api=gh) -> dict:
    gate = {"name": "ZRHP version skew", "key": "skew"}
    try:
        runs = api(f"repos/{repo}/commits/{commit}/check-runs?check_name={urllib.parse.quote(SKEW_CHECK)}"
                   "&filter=latest")["check_runs"]
    except GateError as error:
        return {**gate, "state": "unknown", "ok": False, "detail": str(error)}
    if not runs:
        return {**gate, "state": "did not run", "ok": False, "detail": f"no '{SKEW_CHECK}' check on {commit[:12]}"}
    run = max(runs, key=lambda r: r.get("started_at") or "")
    if run["status"] != "completed":
        return {**gate, "state": "not finished", "ok": False, "detail": run["status"], "url": run.get("html_url")}
    state = {"success": "passed", "failure": "failed", "skipped": "did not run",
             "cancelled": "did not run", "timed_out": "failed"}.get(run["conclusion"], run["conclusion"])
    return {**gate, "state": state, "ok": state == "passed", "detail": f"CI on {commit[:12]}",
            "url": run.get("html_url")}


def fuzz_gate(repo: str, now: datetime.datetime, api=gh, max_age_days: int = FUZZ_MAX_AGE_DAYS) -> dict:
    gate = {"name": "Fuzz (nightly)", "key": "fuzz"}
    try:
        runs = api(f"repos/{repo}/actions/workflows/{FUZZ_WORKFLOW}/runs?branch=main&status=completed&per_page=30")
    except GateError as error:
        return {**gate, "state": "unknown", "ok": False, "detail": str(error)}
    nightly = [r for r in runs.get("workflow_runs", []) if r["event"] in ("schedule", "workflow_dispatch")]
    if not nightly:
        return {**gate, "state": "did not run", "ok": False, "detail": "no nightly fuzz run on main"}
    run = max(nightly, key=lambda r: r["created_at"])
    started = datetime.datetime.fromisoformat(run["created_at"].replace("Z", "+00:00"))
    age = (now - started).days
    base = {**gate, "url": run.get("html_url"), "run_id": run["id"], "date": run["created_at"],
            "commit": run.get("head_sha")}
    try:
        artifacts = api(f"repos/{repo}/actions/runs/{run['id']}/artifacts")["artifacts"]
        artifact = next((a for a in artifacts if a["name"] == FUZZ_ARTIFACT and not a.get("expired")), None)
        if artifact is None:
            return {**base, "state": "unknown", "ok": False,
                    "detail": f"run {run['id']} has no {FUZZ_ARTIFACT} (a skipped run ends green too)"}
        with zipfile.ZipFile(io.BytesIO(api(f"repos/{repo}/actions/artifacts/{artifact['id']}/zip", raw=True))) as z:
            status = json.loads(z.read("fuzz-status.json"))
    except (GateError, KeyError, zipfile.BadZipFile, json.JSONDecodeError) as error:
        return {**base, "state": "unknown", "ok": False, "detail": f"run {run['id']}: {error}"}
    c = status.get("counts", {})
    detail = (f"run {run['id']} ({run['created_at'][:10]}): {c.get('clean', 0)} clean, {c.get('crash', 0)} crashed, "
              f"{c.get('did not run', 0)} did not run")
    state = status.get("overall", "unknown")
    if state != "did not run" and age > max_age_days:
        return {**base, "state": f"{state}, stale", "ok": False, "detail": f"{detail}; {age} days old"}
    return {**base, "state": state, "ok": state == "clean", "detail": detail}


def markdown(report: dict) -> str:
    out = ["**Release gates**", ""]
    for g in report["gates"]:
        link = f" ([run]({g['url']}))" if g.get("url") else ""
        out.append(f"- {g['name']}: **{g['state']}**" + (f", {g['detail']}" if g.get("detail") else "") + link)
    return "\n".join(out) + "\n"


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--repo", required=True)
    parser.add_argument("--commit", required=True)
    parser.add_argument("--out", required=True)
    parser.add_argument("--markdown")
    parser.add_argument("--require", action="append", default=[], choices=["skew", "fuzz"])
    args = parser.parse_args()
    now = datetime.datetime.now(datetime.timezone.utc)
    report = {"schema": 1, "commit": args.commit, "checked": now.strftime("%Y-%m-%dT%H:%M:%SZ"),
              "gates": [skew_gate(args.repo, args.commit), fuzz_gate(args.repo, now)]}
    Path(args.out).write_text(json.dumps(report, indent=2) + "\n")
    if args.markdown:
        Path(args.markdown).write_text(markdown(report))
    failed = []
    for g in report["gates"]:
        print(f"{g['name']}: {g['state']}" + (f" ({g['detail']})" if g.get("detail") else ""))
        if not g["ok"]:
            print(f"::warning::release gate {g['name']}: {g['state']}" + (f", {g['detail']}" if g.get("detail") else ""))
            if g["key"] in args.require:
                failed.append(g["name"])
    if failed:
        sys.exit(f"release-gates: required gate(s) not ok: {', '.join(failed)}")


if __name__ == "__main__":
    main()
