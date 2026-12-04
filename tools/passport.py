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
image is built for, and a source document named as evidence must exist.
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
            if not (ROOT / combo["source"]).exists():
                raise PassportError(f"{path}: {entry['boards']}/{name}: source {combo['source']} does not exist")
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


def boards_from_source() -> list[dict]:
    """The boards this tree releases (tools/release-images.py), as release-images.py would list them."""
    ri = release_images()
    out = []
    for spec in ri.s3_boards():
        out.append({"id": spec["id"], "title": spec["title"], "firmware": "tbr-hub", "layout": spec["layout"],
                    "flash_size": spec["flash_size"], "psram": spec["psram"], "features": spec["features"],
                    "web_install": True, "usb_erase": False, "updater": "safeboot"})
    dongles = [False, True] if ri.has_feature("firmware/donglem/Cargo.toml", "dev") else [False]
    for devtools in dongles:
        d = ri.DONGLE
        out.append({"id": d["id"] + ("-devtools" if devtools else ""), "title": d["title"], "firmware": "zrh-donglem",
                    "layout": d["layout"], "flash_size": d["flash_size"], "psram": d["psram"],
                    "features": d["features"], "web_install": False, "usb_erase": False, "updater": "app"})
    for spec in ri.LITE:
        out.append({"id": spec["id"], "title": spec["title"], "firmware": spec["firmware"],
                    "layout": "safeboot-lite-4mb", "flash_size": ri.LITE_HEADER["flash_size"], "psram": None,
                    "features": spec["features"], "web_install": True, "usb_erase": True, "updater": "safeboot"})
    z = ri.ZBBP
    out.append({"id": z["id"], "title": z["title"], "firmware": z["firmware"], "layout": "safeboot-lite-4mb",
                "flash_size": "4MB", "psram": "quad", "features": z["features"], "web_install": False,
                "usb_erase": False, "updater": "safeboot"})
    return out


# ── The passport ────────────────────────────────────────────────────────


def updater(board: dict, evidence: dict, key: bool) -> dict:
    kind = board["updater"]
    if kind == "safeboot":
        since = evidence.get("updater_key_since")
        installed = ("The updater is written only by a USB install and never updated in the field: a unit keeps "
                     "the updater of the release it was installed from. ")
        if since is not None:
            installed += f"Updaters of {since} and later verify signatures; older ones take releases unchecked."
        elif key:
            installed += ("This release's updater is the first with the release key: units installed from earlier "
                          "releases keep keyless updaters (unchecked) until reflashed over USB.")
        else:
            installed += ("No released updater has the release key yet: every unit installed so far takes releases "
                          "unchecked until its updater is reflashed over USB.")
        return {"kind": "safeboot", "version": board.get("updater_version"), "release_key": key,
                "trust": "verifies the release signature" if key else
                "keyless: installs releases unchecked (SHA-256 only)",
                "field_updated": False, "installed": installed}
    if kind == "app":
        return {"kind": "app", "version": None, "release_key": False,
                "trust": "the hub writes an uploaded image into its other slot; the web UI or Home Assistant checks "
                "it against the release's SHA-256; no signature is checked on the device",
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
            {"path": "USB", "available": True,
             "how": "esptool: the app and the otadata sector, never an erase (the stock firmware and its data "
                    "stay); back to the stock firmware with `stock confirm` or the backup's otadata sector"},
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


def backends(board: dict, entry: dict, evidence: dict) -> list[dict]:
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
        })
    return out


def passport(boards: list[dict], evidence: dict, *, meta: dict, key: bool, gates: dict | None) -> dict:
    images = []
    for board in boards:
        entry = evidence_for(evidence, board["id"])
        images.append({
            "board": board["id"],
            "title": board["title"],
            "firmware": board["firmware"],
            "app_version": board.get("app_version"),
            "layout": board["layout"],
            "flash_size": board["flash_size"],
            "psram": board.get("psram"),
            "web_install": board["web_install"],
            "updater": updater(board, evidence, key),
            "backends": backends(board, entry, evidence),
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


def level_cell(b: dict) -> str:
    ev = b["evidence"]
    return BADGE[ev["level"]] + (f" ({ev['as_of']})" if ev.get("as_of") else "")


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
               "app": "the hub app (uploads, no signature check)", "none": "none (USB only)"}[u["kind"]]
        rec = " · ".join(r["path"] for r in image["recovery"] if r["available"] and r["path"] != "note")
        for i, b in enumerate(image["backends"]):
            first = i == 0
            out.append("| " + " | ".join([
                f"`{image['board']}`" if first else "″",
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
checklist unless its level is HIL-qualified. The ZRHP backend's
simulation is the zigbee-rs NCP's own code
([tools/zrhp-skew](../tools/zrhp-skew/README.md)); EZSP and ZNP run
against the hub's own simulators.

"""


def docs_text() -> str:
    evidence = load_evidence()
    p = passport(boards_from_source(), evidence, meta={}, key=RELEASE_KEY.exists(), gates=None)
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
        manifest = json.loads(Path(args.manifest).read_text())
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
