#!/usr/bin/env python3
"""Compatibility and recovery passport of the hub's images.

Per image (board and flash layout): its updater and what that updater
trusts, its coordinator backends with the radio firmware each needs and the
NCP capabilities the hub uses, the evidence level of every board/backend
combination (built, simulated, field-reported, hil-qualified) and the ways
back (online, a local upload, USB). Made from the release's
`release-manifest.json` (or, for the docs, the board data of
tools/release-images.py) and the hand-maintained tools/passport-evidence.json;
the release's gate results (tools/release-gates.py) are attached as they are.

    tools/passport.py --manifest dist/release-manifest.json [--gates gates.json] \\
        --out dist/compat-passport.json --markdown passport.md     # a release (hub-release.yml)
    tools/passport.py --docs docs/compatibility.md [--check]        # the docs table, from this tree

Every board needs an evidence entry, every backend it lists must be one the
image is built for, and a source document named as evidence must exist. A
combination can carry a known failure (`known_issue`: the releases it
affects, field-reported or found by analysis, the fix and the way out); a
release that is neither listed as affected nor after the recorded fix fails
the passport, so the evidence is brought up to date first. Boards without a
release asset (`unreleased`, with their facts) appear in the docs only.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parent.parent
EVIDENCE = ROOT / "tools/passport-evidence.json"
RELEASE_KEY = ROOT / "keys/release-manifest-ed25519.pub.pem"
SCHEMA = 1
LEVELS = ("built", "simulated", "field-reported", "hil-qualified")
BACKENDS = ("zrhp", "ezsp", "znp")
ISSUE_BASES = ("field-reported", "hil", "analysis")
UPDATERS = ("safeboot", "app", "none")
SHORT = {"zrhp": "ZRHP", "ezsp": "EZSP", "znp": "ZNP"}
PATHS = {"online": "Online", "local upload": "Local upload", "USB": "USB", "note": "Note"}
BADGE = {"built": "⚪ built", "simulated": "🔵 simulated", "field-reported": "🟡 field-reported",
         "hil-qualified": "🟢 HIL-qualified"}


class PassportError(Exception):
    pass


def release_images():
    spec = importlib.util.spec_from_file_location("release_images", ROOT / "tools/release-images.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def source_exists(source: str) -> bool:
    """A repository path, optionally with a `#section`."""
    return (ROOT / source.split("#", 1)[0]).exists()


def check_issue(where: str, issue: dict) -> None:
    affects = issue.get("affects")
    if not isinstance(affects, list) or not affects or not all(isinstance(v, str) for v in affects):
        raise PassportError(f"{where}: known_issue.affects must list the releases it affects")
    if issue.get("basis") not in ISSUE_BASES:
        raise PassportError(f"{where}: known_issue.basis must be one of {', '.join(ISSUE_BASES)}")
    for key in ("summary", "fix", "recovery"):
        if not isinstance(issue.get(key), str) or not issue[key]:
            raise PassportError(f"{where}: known_issue lacks {key}")
    if issue.get("fixed_in") is not None and not isinstance(issue["fixed_in"], str):
        raise PassportError(f"{where}: known_issue.fixed_in is a release or null (not released yet)")


def load_evidence(path: Path = EVIDENCE) -> dict:
    data = json.loads(path.read_text())
    if data.get("schema") != SCHEMA:
        raise PassportError(f"{path}: schema {data.get('schema')!r}, expected {SCHEMA}")
    if tuple(data.get("levels", {})) != LEVELS:
        raise PassportError(f"{path}: levels must be {', '.join(LEVELS)}, in that order")
    for name, backend in data.get("backends", {}).items():
        if name not in BACKENDS:
            raise PassportError(f"{path}: unknown backend {name}")
        for key in ("name", "protocol", "simulated"):
            if not isinstance(backend.get(key), str):
                raise PassportError(f"{path}: backend {name} lacks {key}")
    seen = set()
    for entry in data.get("boards", []):
        for board in entry.get("boards", []):
            if board in seen:
                raise PassportError(f"{path}: {board} has two entries")
            seen.add(board)
        if not entry.get("backends"):
            raise PassportError(f"{path}: {entry.get('boards')} lists no backend")
        for name, combo in entry["backends"].items():
            if name not in data["backends"]:
                raise PassportError(f"{path}: {entry['boards']}: backend {name} is not described")
            if combo.get("level") not in LEVELS:
                raise PassportError(f"{path}: {entry['boards']}/{name}: level {combo.get('level')!r}")
            if combo["level"] in ("field-reported", "hil-qualified") and not combo.get("as_of"):
                raise PassportError(f"{path}: {entry['boards']}/{name}: a {combo['level']} level needs as_of")
            for key in ("radio", "evidence", "source"):
                if not isinstance(combo.get(key), str) or not combo[key]:
                    raise PassportError(f"{path}: {entry['boards']}/{name} lacks {key}")
            if not source_exists(combo["source"]):
                raise PassportError(f"{path}: {entry['boards']}/{name}: source {combo['source']} does not exist")
            if "known_issue" in combo:
                check_issue(f"{path}: {entry['boards']}/{name}", combo["known_issue"])
        facts = entry.get("unreleased")
        if facts is not None:
            if len(entry["boards"]) != 1:
                raise PassportError(f"{path}: an unreleased entry describes one board")
            for key in ("title", "firmware", "layout", "flash_size", "features", "updater"):
                if key not in facts:
                    raise PassportError(f"{path}: unreleased {entry['boards'][0]} lacks {key}")
            if facts["updater"] not in UPDATERS:
                raise PassportError(f"{path}: unreleased {entry['boards'][0]}: updater {facts['updater']!r}")
    return data


def evidence_for(evidence: dict, board: str) -> dict:
    entry = next((e for e in evidence["boards"] if board in e["boards"]), None)
    if entry is None:
        raise PassportError(f"{board}: no entry in tools/passport-evidence.json (add what is known, even `built`)")
    return entry


# ── Boards ──────────────────────────────────────────────────────────────


def updater_kind(board: dict) -> str:
    """`safeboot` (the updater in `factory`), `app` (the hub app writes its other slot: the Dongle Max) or
    `none` (USB only: 0.5.0's interim lite table)."""
    if board.get("safeboot_version") or "safeboot" in board.get("files", {}):
        return "safeboot"
    if board.get("firmware") == "zrh-donglem":
        return "app"
    return "none"


def boards_from_manifest(manifest: dict) -> list[dict]:
    return [{
        "id": b["id"], "title": b["title"], "firmware": b["firmware"], "app_version": b.get("app_version"),
        "layout": b["layout"], "flash_size": b["flash_size"], "psram": b.get("psram"),
        "features": b.get("features") or [], "web_install": b.get("web_install", True) is not False
        or b.get("usb_erase") is True, "usb_erase": b.get("usb_erase", False),
        "updater": updater_kind(b), "updater_version": b.get("safeboot_version"),
    } for b in manifest["boards"]]


# The boards' order in a release manifest (tools/release-images.py main()): the S3 images (BOARDS' order), the
# Dongle Max, the lite edition, the Zigbee Bridge Pro, the GW90-TI, the ZB-GW03, the S3-MG21 (and on a V5LAN
# rev1.1S), the Dongle-MP10, the ZBBridge-PR2.
RELEASE_ORDER = ("thread-br", "dongle-m", "hmg01-plus", "zbbridge-pro", "avatto-gw90", "eachen-zb-gw03",
                 "s3-mg21", "s3-mg21-usj", "sonoff-dongle-mp10", "sonoff-zbbridge-pr2")


def boards_from_source() -> list[dict]:
    """The boards this tree releases: the registry's images (boards/generated/images.json, RFC 0001), in the
    release manifest's order, without a developer edition whose crate lacks its feature."""
    ri = release_images()
    images = ri.load_images()
    s3_order = [b["id"] for b in ri.BOARDS]
    unknown = sorted({i["board"] for i in images} - set(RELEASE_ORDER))
    if unknown:
        raise PassportError(f"images of boards {unknown} not in passport.py's RELEASE_ORDER")

    def rank(i: dict) -> tuple:
        within = s3_order.index(i["id"]) if i["board"] == "thread-br" else (i["edition"] != "full", bool(i["shares"]))
        return RELEASE_ORDER.index(i["board"]), within

    out = []
    for i in sorted(images, key=rank):
        need = i["requires_feature"]
        if need and not ri.has_feature(f"{i['crate']}/Cargo.toml", need):
            continue
        out.append({"id": i["id"], "title": i["title"], "firmware": i["firmware"], "layout": i["layout"],
                    "flash_size": i["flash"]["size"], "psram": i["psram"], "features": i["features"],
                    "web_install": i["web_install"], "usb_erase": i["usb_erase"],
                    "updater": "safeboot" if i["updater"] else "app"})
    return out


# ── The passport ────────────────────────────────────────────────────────


# The last hub release whose app cannot install the updater (docs/safeboot.md, "Updating the updater").
HUB_WITHOUT_UPDATER_INSTALL = "0.7.1"


def updater(board: dict, evidence: dict, key: bool, version: str | None = None) -> dict:
    """`version`: the release's (`None`: this tree, for the docs)."""
    kind = board["updater"]
    if kind == "safeboot":
        since = evidence.get("updater_key_since")
        online = version is None or version_key(version) > version_key(HUB_WITHOUT_UPDATER_INSTALL)
        if online:
            installed = ("The hub installs the updater of a signed release for its board online (hub releases after "
                         f"{HUB_WITHOUT_UPDATER_INSTALL}: Settings › Firmware › Upload firmware file with its zrh-safeboot file); the updater never "
                         "writes itself, and a unit on an older hub keeps the updater it was installed with until "
                         "its hub is updated or a USB install. ")
            replaced = "until replaced (online by the hub, or over USB)"
        else:
            installed = ("The updater is written only by a USB install and never updated in the field: a unit keeps "
                         "the updater of the release it was installed from. ")
            replaced = "until reflashed over USB"
        if since is not None:
            installed += f"Updaters of {since} and later verify signatures; older ones take releases unchecked."
        elif key:
            installed += ("This release's updater is the first with the release key: units installed from earlier "
                          f"releases keep keyless updaters (unchecked) {replaced}.")
        else:
            installed += ("No released updater has the release key yet: every unit installed so far takes releases "
                          f"unchecked {replaced}.")
        return {"kind": "safeboot", "version": board.get("updater_version"), "release_key": key,
                "trust": "verifies the release signature" if key else
                "keyless: installs releases unchecked (SHA-256 only)",
                "field_updated": online, "installed": installed}
    if kind == "app":
        trust = ("the hub writes an uploaded image into its other slot after checking the file's signed release "
                 "statement against the release keys compiled into the running image (`verified`); an upload "
                 "without a statement is written `unauthenticated`" if key else
                 "the hub writes an uploaded image into its other slot; the web UI or Home Assistant checks "
                 "it against the release's SHA-256; no signature is checked on the device")
        return {"kind": "app", "version": None, "release_key": key, "trust": trust,
                "field_updated": True, "installed": "Updated with every app update."}
    return {"kind": "none", "version": None, "release_key": False,
            "trust": "no update path on the device: USB only", "field_updated": False,
            "installed": "No updater in this layout."}


def recovery(board: dict, entry: dict) -> list[dict]:
    kind = board["updater"]
    if kind == "safeboot":
        usb = ("the web flasher (the full image, with an erase) or esptool; esptool writes the app alone at its "
               "slot without an erase, keeping settings and devices" if board["web_install"] else
               "esptool: the app alone at its slot without an erase keeps settings and devices, the full image "
               "with an erase reinstalls everything")
        paths = [
            {"path": "online", "available": True,
             "how": "the updater downloads the release from GitHub (Settings › Firmware, Home Assistant's update entity)"},
            {"path": "local upload", "available": True,
             "how": "an app file uploaded to the updater with the API token (web UI, Home Assistant, POST /upload); "
                    "six quick resets or four crashes in a row start the updater"},
            {"path": "USB", "available": True, "how": usb},
        ]
    elif kind == "app":
        paths = [
            {"path": "online", "available": False,
             "how": "not on the device: the web UI or Home Assistant downloads the release and uploads it"},
            {"path": "local upload", "available": True,
             "how": "an app file through Settings › Firmware (firmware/*) into the other app slot"},
            {"path": "USB", "available": True, "how": "esptool: the app into its slot, as the board's notes say"},
        ]
    else:
        paths = [
            {"path": "online", "available": False, "how": "no updater in this layout"},
            {"path": "local upload", "available": False, "how": "no updater in this layout"},
            {"path": "USB", "available": True, "how": "the full image over USB (the web flasher or esptool)"},
        ]
    if entry.get("recovery"):
        paths.append({"path": "note", "available": True, "how": entry["recovery"]})
    return paths


def version_key(version: str) -> tuple:
    """`X.Y.Z[-pre]` in release order (a pre-release before its release)."""
    base, _, pre = version.partition("-")
    nums = tuple(int(n) if n.isdigit() else 0 for n in base.split("."))
    return nums + ((0, pre) if pre else (1, ""),)


def issue(known: dict, version: str | None) -> dict:
    """A combination's known failure, with whether the passport's release has it (`None` for the docs):
    listed in `affects`, yes; older than every affected release, or at or after `fixed_in`, no; anything
    else is not known, and the evidence must say which."""
    out = dict(known)
    if version is not None:
        v = version_key(version)
        fixed = known.get("fixed_in")
        if version in known["affects"]:
            out["this_release"] = True
        elif v < min(version_key(a) for a in known["affects"]):
            out["this_release"] = False
        elif fixed is not None and v >= version_key(fixed):
            out["this_release"] = False
        else:
            raise PassportError(
                f"a known issue ({known['summary']}) affects {', '.join(known['affects'])} and has no fixed_in: "
                f"record whether {version} has it (add it to affects, or set fixed_in) in tools/passport-evidence.json")
    return out


def backends(board: dict, entry: dict, evidence: dict, version: str | None = None) -> list[dict]:
    built_for = {f for f in board["features"] if f in BACKENDS}
    listed = set(entry["backends"])
    if built_for and built_for != listed:
        raise PassportError(f"{board['id']}: built for {sorted(built_for)}, the evidence lists {sorted(listed)}")
    out = []
    for name in sorted(listed, key=BACKENDS.index):
        combo = entry["backends"][name]
        about = evidence["backends"][name]
        out.append({
            "backend": name,
            "name": about["name"],
            "radio": combo["radio"],
            "protocol": about["protocol"],
            "capabilities": about.get("capabilities", []),
            "simulated_by": about["simulated"],
            "evidence": {"level": combo["level"], "as_of": combo.get("as_of"), "detail": combo["evidence"],
                         "source": combo["source"]},
            "known_issue": issue(combo["known_issue"], version) if "known_issue" in combo else None,
        })
    return out


def passport(boards: list[dict], evidence: dict, *, meta: dict, key: bool, gates: dict | None) -> dict:
    images = []
    for board in boards:
        entry = evidence_for(evidence, board["id"])
        images.append({
            **({"unreleased": True} if board.get("unreleased") else {}),
            "board": board["id"],
            "title": board["title"],
            "firmware": board["firmware"],
            "app_version": board.get("app_version"),
            "layout": board["layout"],
            "flash_size": board["flash_size"],
            "psram": board.get("psram"),
            "web_install": board["web_install"],
            "updater": updater(board, evidence, key, meta.get("version")),
            "backends": backends(board, entry, evidence, meta.get("version")),
            "recovery": recovery(board, entry),
        })
    return {"schema": SCHEMA, **meta, "levels": evidence["levels"], "release_gates": gates, "images": images}


def release_meta(manifest: dict) -> dict:
    return {
        "product": manifest["product"], "tag": manifest["tag"], "version": manifest["version"],
        "commit": manifest["commit"],
        "release_signature": "unsigned" if manifest.get("signature") == "unsigned" else "signed",
        "zrhp": manifest.get("zrhp"),
    }


# ── Markdown ────────────────────────────────────────────────────────────


def issue_text(known: dict) -> str:
    if known.get("this_release"):
        return "🔴 **broken in this release**"
    when = ", ".join(known["affects"])
    basis = " (by analysis)" if known["basis"] == "analysis" else ""
    fixed = f", fixed in {known['fixed_in']}" if known.get("fixed_in") else ""
    return f"🔴 broken in {when}{basis}{fixed}"


def level_cell(b: dict) -> str:
    ev = b["evidence"]
    cell = BADGE[ev["level"]] + (f" ({ev['as_of']})" if ev.get("as_of") else "")
    if b.get("known_issue"):
        cell = issue_text(b["known_issue"]) + "; " + cell
    return cell


def image_details(image: dict) -> list[str]:
    u = image["updater"]
    out = [f"- Updater: {u['trust']}. {u['installed']}"]
    for b in image["backends"]:
        ev = b["evidence"]
        caps = "; ".join(f"{c['name']}" + (f" (bit {c['bit']})" if "bit" in c else "") + f": {c['use']}"
                         for c in b["capabilities"])
        out.append(f"- {b['name']} on {b['radio']}: {b['protocol']}. Evidence: {ev['level']}"
                   + (f" ({ev['as_of']})" if ev.get("as_of") else "") + f", {ev['detail']} ({ev['source']}). "
                   f"Simulated by {b['simulated_by']}." + (f" NCP capabilities: {caps}." if caps else ""))
        known = b.get("known_issue")
        if known:
            basis = {"analysis": "found by analysis, not run", "field-reported": "field-reported",
                     "hil": "seen on lab hardware"}[known["basis"]]
            fixed = f"fixed in {known['fixed_in']}" if known.get("fixed_in") else "the fix is not released yet"
            out.append(f"- **Known failure** with {b['name']} in {', '.join(known['affects'])} ({basis}): "
                       f"{known['summary'].rstrip('.')}. Fix: {known['fix'].rstrip('.')} ({fixed}). "
                       f"Way out: {known['recovery'].rstrip('.')}.")
    for r in image["recovery"]:
        out.append(f"- {PATHS[r['path']]}: " + ("" if r["available"] else "no, ") + r["how"].rstrip(".") + ".")
    return out


def render(p: dict, *, title: bool = True) -> str:
    out = ["## Compatibility and recovery passport", ""] if title else []
    if p.get("tag"):
        sig = p.get("release_signature")
        out += [f"Release {p['tag']} ({(p.get('commit') or '')[:12]}): release manifest **{sig}**. "
                "Evidence levels are per board and radio backend; a level names the release it was seen on.", ""]
    out += ["| Image | Layout | Updater | Backend, radio | Evidence | Recovery |", "|---|---|---|---|---|---|"]
    for image in p["images"]:
        u = image["updater"]
        upd = {"safeboot": f"`{u.get('version') or 'zrh-safeboot'}`: "
               + ("release key" if u["release_key"] else "**keyless** (unchecked)"),
               "app": "the hub app (uploads; " + ("checks release statements)" if u["release_key"]
                                                  else "no signature check)"),
               "none": "none (USB only)"}[u["kind"]]
        rec = " · ".join(r["path"] for r in image["recovery"] if r["available"] and r["path"] != "note")
        name = f"`{image['board']}`" + (" (no release)" if image.get("unreleased") else "")
        for i, b in enumerate(image["backends"]):
            first = i == 0
            out.append("| " + " | ".join([
                name if first else "″",
                image["layout"] if first else "",
                upd if first else "",
                f"{SHORT[b['backend']]}: {b['radio']}",
                level_cell(b),
                rec if first else "",
            ]) + " |")
    out += ["", "| Level | Means |", "|---|---|"]
    out += [f"| {BADGE[k]} | {v} |" for k, v in p["levels"].items()]
    gates = p.get("release_gates")
    if gates:
        out += ["", "**Release gates**", ""]
        out += [f"- {g['name']}: **{g['state']}**" + (f" ({g['detail']})" if g.get("detail") else "")
                for g in gates.get("gates", [])]
    # Images with the same evidence, updater and recovery share one entry.
    groups: dict[str, list[str]] = {}
    for image in p["images"]:
        groups.setdefault("\n".join(image_details(image)), []).append(image["board"])
    out += ["", "<details><summary>Per image: evidence, NCP requirements, updater trust, recovery</summary>", ""]
    for body, boards in groups.items():
        out += [", ".join(f"**`{b}`**" for b in boards), "", body, ""]
    out += ["</details>", ""]
    return "\n".join(out)


DOC_HEAD = """# Compatibility and recovery

Generated by `tools/passport.py --docs docs/compatibility.md` from the
boards of `tools/release-images.py` and the evidence in
`tools/passport-evidence.json`; CI fails when it is out of date. Each
release attaches the same passport for its own images
(`compat-passport.json`, and the table in its release notes) with the
release's signature state and gate results; the web flasher shows an
image's entry before it installs.

Read a row as: on this image, with this radio firmware, the hub has been
*built*, *simulated*, *field-reported* or *HIL-qualified* (the legend
below), as of the release in brackets. A level is never carried to a
newer release silently, and nothing here says a board passed a hardware
checklist unless its level is HIL-qualified. A combination with a known
failure is marked 🔴 with the releases it affects, its fix and the way
out; boards built in CI without a release asset are listed as such. The
ZRHP backend's
simulation is the zigbee-rs NCP's own code
([tools/zrhp-skew](../tools/zrhp-skew/README.md)); EZSP and ZNP run
against the hub's own simulators.

"""


def unreleased_boards(evidence: dict) -> list[dict]:
    """Boards built in CI without a release asset (the docs list them, a release never does)."""
    return [{"id": e["boards"][0], "unreleased": True, "psram": None, "web_install": False, "usb_erase": False,
             **e["unreleased"]} for e in evidence["boards"] if e.get("unreleased")]


def docs_text() -> str:
    evidence = load_evidence()
    released = boards_from_source()
    clash = {b["id"] for b in released} & {b["id"] for b in unreleased_boards(evidence)}
    if clash:
        raise PassportError(f"tools/passport-evidence.json: {', '.join(sorted(clash))} is released now: drop `unreleased`")
    p = passport(released + unreleased_boards(evidence), evidence, meta={}, key=RELEASE_KEY.exists(), gates=None)
    known = {b["board"] for b in p["images"]}
    stale = sorted({b for e in evidence["boards"] for b in e["boards"]} - known)
    if stale:
        raise PassportError(f"tools/passport-evidence.json names boards this tree does not release: {', '.join(stale)}")
    return DOC_HEAD + render(p, title=False)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--manifest", help="a release's release-manifest.json")
    parser.add_argument("--gates", help="tools/release-gates.py output to attach")
    parser.add_argument("--out", help="the passport (JSON)")
    parser.add_argument("--markdown", help="the passport as Markdown (release notes)")
    parser.add_argument("--docs", help="write the docs page from this tree's boards")
    parser.add_argument("--check", action="store_true", help="with --docs: fail if the page is out of date")
    args = parser.parse_args()
    try:
        if args.docs:
            text = docs_text()
            path = Path(args.docs)
            if args.check:
                if not path.is_file() or path.read_text() != text:
                    raise PassportError(f"{path} is out of date: run tools/passport.py --docs {path}")
            else:
                path.write_text(text)
            return
        if not args.manifest:
            parser.error("--manifest or --docs")
        # The full manifest (a signed one names it: tools/release-images.py FULL_MANIFEST).
        manifest = release_images().load_manifest(Path(args.manifest))
        gates = json.loads(Path(args.gates).read_text()) if args.gates else None
        p = passport(boards_from_manifest(manifest), load_evidence(), meta=release_meta(manifest),
                     key=RELEASE_KEY.exists(), gates=gates)
        text = json.dumps(p, indent=2, ensure_ascii=False) + "\n"
        if args.out:
            Path(args.out).write_text(text)
        else:
            print(text, end="")
        if args.markdown:
            Path(args.markdown).write_text(render(p))
    except (PassportError, OSError, KeyError, json.JSONDecodeError) as error:
        sys.exit(f"passport: {error}")


if __name__ == "__main__":
    main()
