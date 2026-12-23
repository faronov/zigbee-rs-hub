#!/usr/bin/env python3
"""THIRD-PARTY-NOTICES for a hub kit: the licence texts of everything in it.

    tools/kit/third_party_notices.py --out FILE \\
        --cargo-metadata METADATA.json --root zigbee-rs-hub --workspace DIR \\
        [--overrides tools/kit/licences/overrides.json] \\
        [--runtime 'LABEL=FILE' ...] \\
        [--go-root GOROOT] [--go-module PATH@VERSION=DIR ...] \\
        [--firmware DIR --firmware-name NAME]

- Rust: METADATA.json is `cargo metadata --format-version 1 --locked
  --filter-platform TARGET` of the hub's manifest (default features, as the
  kit is built). Every crate reached from ROOT through normal dependencies
  (what is linked; build-script and dev dependencies are not) gets the
  licence files of its package (LICENSE*, LICENCE*, COPYING*, NOTICE*,
  UNLICENSE*, COPYRIGHT*, the manifest's `license-file`), or, for a git
  dependency, those of its repository root. The workspace's own crates take
  the workspace's. A crate whose package has none takes the texts named for
  its exact name and version in the overrides file (copied from the
  crate's upstream repository, with the source recorded there). A crate
  without any licence text still fails the run.
  MPL-2.0 crates get their source link (crates.io, repository).
- Runtime: each --runtime adds a text linked into the hub outside cargo's
  graph (the musl C library's COPYRIGHT, the Rust standard library's
  COPYRIGHT-library.html from the toolchain's share/doc/rust). An HTML
  file is copied next to --out under its own name and referred to.
- Go: GOROOT's LICENSE and each module's directory (`go list -m -json` /
  `go list -deps -f '{{.Module.Dir}}'`). A module without a LICENSE fails.
- Firmware: the distinct licence and copyright headers of the C sources in
  DIR (a checkout of the firmware's commit), with the files that carry each,
  and DIR/LICENSES/README.md.

Identical texts are printed once with every package that carries them.
"""

import argparse
import shutil
import json
import os
import re
import sys
from collections import OrderedDict

LICENSE_FILE = re.compile(r"^(LICEN[CS]E|COPYING|NOTICE|UNLICENSE|COPYRIGHT)([-._].*)?$", re.I)


def licence_files(d):
    try:
        names = sorted(os.listdir(d))
    except OSError:
        return []
    out = []
    for n in names:
        p = os.path.join(d, n)
        if os.path.isfile(p) and LICENSE_FILE.match(n):
            out.append(p)
        elif os.path.isdir(p) and n.upper() in ("LICENSES", "LICENCES"):
            out += [os.path.join(p, m) for m in sorted(os.listdir(p)) if os.path.isfile(os.path.join(p, m))]
    return out


def repo_root(d):
    """The checkout root of a git dependency (the directory with .git, or the
    top of cargo's checkout directory)."""
    cur = d
    while True:
        if os.path.exists(os.path.join(cur, ".git")):
            return cur
        parent = os.path.dirname(cur)
        if parent == cur or os.path.basename(os.path.dirname(parent)) == "checkouts":
            return cur if os.path.basename(os.path.dirname(parent)) == "checkouts" else None
        cur = parent


def read(p):
    with open(p, encoding="utf-8", errors="replace") as f:
        return f.read().strip("\n")


def fenced(t):
    """A code block around t that no backtick run inside t can close."""
    runs = [len(r) for r in re.findall(r"`+", t)]
    f = "`" * max(3, max(runs, default=0) + 1)
    return [f, t, f]


def norm(t):
    return re.sub(r"\s+", " ", t).strip()


def load_overrides(path):
    if not path:
        return {}
    base = os.path.dirname(os.path.abspath(path))
    out = {}
    for key, v in json.load(open(path)).items():
        if key.startswith("_"):
            continue
        files = [os.path.join(base, f) for f in v["files"]]
        for f in files:
            if not os.path.isfile(f):
                sys.exit(f"{path}: {key}: {f} does not exist")
        out[key] = (files, v["source"])
    return out


def rust(meta_path, root_name, workspace, overrides):
    m = json.load(open(meta_path))
    pk = {p["id"]: p for p in m["packages"]}
    nodes = {n["id"]: n for n in m["resolve"]["nodes"]}
    roots = [p["id"] for p in m["packages"] if p["name"] == root_name]
    if len(roots) != 1:
        sys.exit(f"{root_name}: {len(roots)} packages of that name")
    seen, stack = set(), roots[:]
    while stack:
        i = stack.pop()
        if i in seen:
            continue
        seen.add(i)
        for d in nodes[i]["deps"]:
            if any(k["kind"] is None for k in d["dep_kinds"]):
                stack.append(d["pkg"])
    ws_files = licence_files(workspace)
    if not ws_files:
        sys.exit(f"{workspace}: the workspace has no licence file")
    entries, missing = [], []
    for i in sorted(seen, key=lambda i: (pk[i]["name"], pk[i]["version"])):
        p = pk[i]
        d = os.path.dirname(p["manifest_path"])
        if p["source"] is None:
            files = ws_files
        else:
            files = licence_files(d)
            if p.get("license_file"):
                lf = os.path.join(d, p["license_file"])
                if os.path.isfile(lf) and lf not in files:
                    files.append(lf)
            if not files and p["source"].startswith("git+"):
                r = repo_root(d)
                files = licence_files(r) if r else []
        source = None
        if not files and f"{p['name']} {p['version']}" in overrides:
            files, source = overrides[f"{p['name']} {p['version']}"]
        if not files:
            missing.append(f"{p['name']} {p['version']} ({p.get('license')}, {d})")
            continue
        label = f"{p['name']} {p['version']} ({p.get('license') or 'see text'})"
        if p["source"] is None:
            label += ", this repository"
        elif p["source"].startswith("git+"):
            label += ", " + p["source"].split("+", 1)[1].split("#")[0]
        if "MPL" in (p.get("license") or ""):
            label += f"; source: https://crates.io/crates/{p['name']}/{p['version']}"
            if p.get("repository"):
                label += f", {p['repository']}"
        if source:
            label += f"; text from {source}"
        entries.append((label, files))
    if missing:
        sys.exit("crates without a licence text:\n  " + "\n  ".join(missing))
    return entries


def firmware(d):
    hdr = re.compile(r"/\*.*?\*/", re.S)
    groups = OrderedDict()
    for top, _, names in os.walk(d):
        if "/.git" in top:
            continue
        for n in sorted(names):
            if not n.endswith((".c", ".h")):
                continue
            p = os.path.join(top, n)
            m = hdr.search(read(p)[:8000])
            if not m:
                continue
            t = m.group(0)
            if not re.search(r"copyright|licen[cs]e|warrant", t, re.I):
                continue
            # The notice part only (from the first licence or ownership
            # sentence; file-specific headers above it are not notices).
            k = re.search(r"(This software is owned|Copyright|Licensed|Permission is hereby|THIS SOFTWARE)", t)
            notice = "\n".join(l.strip(" /*") for l in t[k.start():].splitlines()).strip()
            groups.setdefault(norm(notice), (notice, []))[1].append(os.path.relpath(p, d))
    return groups


def main():
    a = argparse.ArgumentParser()
    a.add_argument("--out", required=True)
    a.add_argument("--cargo-metadata")
    a.add_argument("--root", default="zigbee-rs-hub")
    a.add_argument("--workspace")
    a.add_argument("--overrides")
    a.add_argument("--runtime", action="append", default=[])
    a.add_argument("--go-root")
    a.add_argument("--go-module", action="append", default=[])
    a.add_argument("--firmware")
    a.add_argument("--firmware-name", default="the radio firmware")
    o = a.parse_args()

    texts = OrderedDict()  # normalized text -> (text, [labels])

    def add(label, files):
        for f in files:
            t = read(f)
            if not t:
                sys.exit(f"{label}: empty licence file {f}")
            texts.setdefault((norm(t)), (t, []))[1].append(f"{label}: {os.path.basename(f)}")

    out = ["# Third-party notices", "", "The licence and notice texts of the software in this kit, generated by "
           "`tools/kit/third_party_notices.py` of zigbee-rs-hub. Each text is printed once, after the list of the "
           "packages whose files carry it.", ""]
    sections = []
    if o.cargo_metadata:
        entries = rust(o.cargo_metadata, o.root, o.workspace, load_overrides(o.overrides))
        sections.append(("The hub (Rust crates linked into it)", entries))
    if o.runtime:
        entries, refs = [], []
        for spec in o.runtime:
            label, f = spec.split("=", 1)
            if not os.path.isfile(f) or not read(f):
                sys.exit(f"{label}: no text in {f}")
            if f.endswith(".html"):
                shutil.copyfile(f, os.path.join(os.path.dirname(os.path.abspath(o.out)), os.path.basename(f)))
                refs.append(f"- {label}: `{os.path.basename(f)}` in this kit, as the toolchain ships it.")
            else:
                entries.append((label, [f]))
        sections.append(("The hub (runtime libraries linked into it)", entries, refs))
    if o.go_root or o.go_module:
        entries = []
        if o.go_root:
            f = licence_files(o.go_root)
            if not f:
                sys.exit(f"{o.go_root}: no Go LICENSE")
            entries.append(("Go (standard library and runtime)", f))
        for spec in o.go_module:
            name, d = spec.split("=", 1)
            f = licence_files(d)
            if not f:
                sys.exit(f"{name}: no licence file in {d}")
            entries.append((name, f))
        sections.append(("The tool (Go)", entries))
    for title, entries, *refs in sections:
        texts.clear()
        for label, files in entries:
            add(label, files)
        out += [f"## {title}", "", f"{len(entries) + len(refs[0] if refs else [])} packages.", ""]
        if refs and refs[0]:
            out += refs[0] + [""]
        for t, labels in texts.values():
            out += ["### " + "; ".join(labels[:3]) + (f" and {len(labels) - 3} more" if len(labels) > 3 else ""), ""]
            if len(labels) > 3:
                out += ["Carried by: " + "; ".join(labels), ""]
            out += fenced(t) + [""]
    if o.firmware:
        groups = firmware(o.firmware)
        if not groups:
            sys.exit(f"{o.firmware}: no licence headers found")
        out += [f"## {o.firmware_name}", "", f"{len(groups)} distinct licence and copyright notices in its C sources.", ""]
        readme = os.path.join(o.firmware, "LICENSES", "README.md")
        if os.path.isfile(readme):
            out += ["### LICENSES/README.md of the firmware's repository", "", *fenced(read(readme)), ""]
        for notice, files in groups.values():
            out += [f"### {files[0]}" + (f" and {len(files) - 1} more files" if len(files) > 1 else ""), "", *fenced(notice), ""]
    with open(o.out, "w") as f:
        f.write("\n".join(out))
    print(f"{o.out}: {sum(1 for l in out if l.startswith('### '))} notices")


if __name__ == "__main__":
    main()
