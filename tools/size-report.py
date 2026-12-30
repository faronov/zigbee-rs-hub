#!/usr/bin/env python3
"""Firmware size breakdown of a zigbee-rs-hub ELF, and image sizes against a base.

    tools/size-report.py [--top N] [--sym N] <elf> [<esp-idf build dir>]
        [--record OUT.json --image NAME --app-bin APP.bin --slot BYTES [--reserve BYTES] [--warn-below BYTES]
         [--long-calls-bin APP.bin]]
    tools/size-report.py --compare BASE_DIR HEAD_DIR [--owners N] [--base-label TEXT]
    tools/size-report.py --growth-gate BASE_DIR HEAD_DIR
    tools/size-report.py --save-owners OUT.json <esp-idf build dir>

Attributes every sized symbol of the image (flash code, flash rodata,
IRAM, DRAM data/bss) to an owner:
- C/asm symbols: the ESP-IDF component (or toolchain / prebuilt library)
  whose static archive defines them (`nm` of every archive the ESP-IDF
  build and the IDF prebuilt `lib/esp32s3` folders contain);
- Rust symbols: the crate of the demangled path (`<T as Trait>::f`
  counts for T's crate).
Bytes no symbol covers (alignment, literal pools without a symbol,
string tables) are shown as "(unattributed)". The build dir defaults to
the newest `esp-idf-sys-*/out/build` next to the ELF; its CMakeCache's
IDF_TARGET (else the `nm`'s name) gives the chip whose prebuilt and
toolchain libraries are read. Needs the Xtensa binutils (`NM`, default
`xtensa-esp32s3-elf-nm`; `xtensa-esp32-elf-nm` for the classic ESP32) on
PATH, e.g. from `.embuild`.

`--save-owners` writes the build dir's symbol owners (the archives'
`nm`, with the chip) to a JSON file, which stands in for the build dir
later (`<elf> OUT.json`): the 8 MB S3 images' ESP-IDF build is rebuilt
with the 4 MB images' sdkconfig in the same target dir
(tools/build-hub-firmware.sh, `ZRH_SAVE_OWNERS`), whose archives would
leave the 8 MB images' own components (esp-mqtt, the core dump writer,
...) without an owner.

`--record` writes the image's size record (JSON): the app image's bytes
(`--app-bin`, the ESP app image), its slot and the reserve CI keeps free
in it, and the image bytes of every owner. `--compare` reads the records
of two directories (a base build's and this one's, `<image>.json`) and
prints a Markdown summary: per image the app bytes, their change, the
headroom (slot left, and left above the reserve) and the owners that
changed most (CI's size summary on pull requests). `--warn-below` in a
record: with less left in the slot the summary begins with a warning.
`--growth-gate` fails (exit 1) when an image for 4 MB flash grew by more
than GROWTH_LIMIT bytes (docs/ci.md, "Image sizes").
"""

import argparse
import glob
import json
import os
import re
import subprocess
import sys
from collections import defaultdict

NM = os.environ.get("NM", "xtensa-esp32s3-elf-nm")
CPPFILT = os.environ.get("CPPFILT", "xtensa-esp32s3-elf-c++filt")

# Section name -> region shown in the table.
REGIONS = [
    (".flash.text", "flash code"),
    (".flash.rodata", "flash rodata"),
    (".iram0", "IRAM"),
    (".dram0.data", "DRAM data"),
    (".dram0.bss", "DRAM bss"),
    (".rtc", "RTC"),
]


def run(*args):
    return subprocess.run(args, check=True, capture_output=True, text=True).stdout


def parse_sections(text):
    """Allocated sections: (start, end, region, name, stored in the image)."""
    out = []
    lines = text.splitlines()
    for i, line in enumerate(lines):
        f = line.split()
        if len(f) < 7 or not f[0].isdigit() or i + 1 >= len(lines):
            continue
        flags = {s.strip() for s in lines[i + 1].split(",")}
        if "ALLOC" not in flags:
            continue
        name, size, vma = f[1], int(f[2], 16), int(f[3], 16)
        if not size:
            continue
        loaded = "LOAD" in flags and "CONTENTS" in flags
        region = {".flash.appdesc": "flash rodata", ".noinit": "DRAM bss"}.get(name)
        if region is None:
            region = next((r for prefix, r in REGIONS if name.startswith(prefix)), None)
        # NOLOAD flash sections reserve address space but add no image bytes.
        if region is None or (region.startswith("flash ") and not loaded):
            continue
        out.append((vma, vma + size, region, name, loaded))
    return out


def sections(elf):
    return parse_sections(run(NM.replace("-nm", "-objdump"), "-h", elf))


def accounted_symbols(symbols):
    """Count aliases and partial overlaps once, independently in each section."""
    ends = defaultdict(int)
    for addr, size, name, region, loaded, section in sorted(symbols):
        end = addr + size
        count = max(0, end - max(addr, ends[section]))
        ends[section] = max(ends[section], end)
        yield count, name, region, loaded


def archive_owner(path):
    base = os.path.basename(path)
    m = re.search(r"/build/esp-idf/([^/]+)/", path)
    if m:
        return m.group(1)
    m = re.search(r"/components/([^/]+)/lib/", path)
    if m:
        return f"{m.group(1)} ({base})"
    m = re.search(r"/(?:managed_)?components/([^/]+)/", path)
    if m:
        return m.group(1)
    return "toolchain " + base


def chip_of(cmake_cache, nm=NM):
    """The ESP-IDF target: the build's CMakeCache IDF_TARGET, else the `nm`'s
    name (`xtensa-esp32-elf-nm`: esp32), else esp32s3."""
    m = re.search(r"^IDF_TARGET:\w+=(\S+)$", cmake_cache or "", re.M)
    if m:
        return m.group(1)
    m = re.match(r"(?:xtensa|riscv32)-(esp32\w*)-elf-nm$", os.path.basename(nm))
    return m.group(1) if m else "esp32s3"


def archives(build_dir, idf_dir, chip):
    paths = [p for p in glob.glob(os.path.join(build_dir, "**", "*.a"), recursive=True) if "/bootloader/" not in p]
    if idf_dir:
        paths += glob.glob(os.path.join(idf_dir, "components", "**", chip, "*.a"), recursive=True)
    tc = os.path.dirname(os.path.dirname(subprocess.run(["which", NM], capture_output=True, text=True).stdout.strip()))
    for lib in ("libc.a", "libm.a", "libgcc.a", "libstdc++.a", "libnosys.a"):
        paths += [p for p in glob.glob(os.path.join(tc, "**", chip, "**", lib), recursive=True) if "no-rtti" not in p and "picolibc" not in p][:1]
    owner = {}
    for p in paths:
        try:
            text = run(NM, "--defined-only", p)
        except subprocess.CalledProcessError:
            continue
        who = archive_owner(p)
        for line in text.splitlines():
            f = line.split()
            if len(f) == 3:
                owner.setdefault(f[2], who)
    return owner


RUST_PREFIXES = ("_ZN", "_R")


def rust_crate(demangled):
    s = demangled
    while s.startswith("<"):
        s = s[1:]
        s = s.lstrip("&*").replace("mut ", "", 1).replace("dyn ", "", 1).replace("const ", "", 1)
    s = s.lstrip("[(")
    m = re.match(r"([A-Za-z_][A-Za-z0-9_]*)", s)
    return m.group(1) if m else "?"


def build_owners(build_dir):
    """The chip and the symbol owners of an ESP-IDF build dir (empty without one)."""
    if not build_dir:
        return chip_of(""), {}
    idf_dir = None
    cache_text = ""
    cache = os.path.join(build_dir, "CMakeCache.txt")
    if os.path.exists(cache):
        cache_text = open(cache).read()
        m = re.search(r"^esp-idf_SOURCE_DIR:\w+=(.*)$", cache_text, re.M)
        idf_dir = m.group(1) if m else None
    chip = chip_of(cache_text)
    return chip, archives(build_dir, idf_dir, chip)


def load_owners(path):
    """A `--save-owners` file: (chip, owners)."""
    with open(path) as f:
        saved = json.load(f)
    return saved["chip"], saved["owners"]


def record(image, app, slot, reserve, owners, chip, warn_below=0, long_calls=None):
    """An image's size record (`--record`)."""
    return {"image": image, "chip": chip, "app": app, "slot": slot, "reserve": reserve,
            **({"warn_below": warn_below} if warn_below else {}),
            **({"long_calls": long_calls} if long_calls else {}),
            "owners": {who: n for who, n in sorted(owners.items()) if n}}


# A pull request may add this much to an image whose app slot is one of a 4 MB flash (the others'
# have MiBs to spare); more needs the label `size-ok`.
GROWTH_LIMIT = 4096
SMALL_SLOT = 3 * 1024 * 1024


def grown(base, head):
    """The images `--growth-gate` fails for: (name, bytes added, bytes left in the slot)."""
    return [(name, h["app"] - base[name]["app"], h["slot"] - h["app"]) for name, h in sorted(head.items())
            if name in base and h["slot"] <= SMALL_SLOT and h["app"] - base[name]["app"] > GROWTH_LIMIT]


def tight(head):
    """The images with less left in their slot than their record's `warn_below`."""
    return [(name, h["slot"] - h["app"], h["warn_below"]) for name, h in sorted(head.items())
            if h["slot"] - h["app"] < h.get("warn_below", 0)]


def load_records(directory):
    out = {}
    for path in sorted(glob.glob(os.path.join(directory, "*.json"))) if directory else []:
        try:
            with open(path) as f:
                r = json.load(f)
        except (OSError, ValueError):
            continue
        if isinstance(r, dict) and isinstance(r.get("image"), str) and isinstance(r.get("app"), int):
            out[r["image"]] = r
    return out


def signed(n):
    return f"{n:+,}" if n else "0"


def compare(base, head, owners=8, base_label="base"):
    """Markdown: per image the app bytes against the base, the headroom in its slot, and the owners
    whose bytes changed most."""
    lines = [f"### Firmware size against {base_label}", ""]
    if not head:
        return "\n".join(lines + ["No size records in this build.", ""])
    for name, left, want in tight(head):
        lines += ["> [!WARNING]", f"> **{name}** has {left:,} B left in its slot, less than {want:,} B.", ""]
    long = {name: h["long_calls"] for name, h in sorted(head.items()) if "long_calls" in h}
    for name, app in long.items():
        if app > head[name]["slot"]:
            lines += ["> [!WARNING]", f"> **{name}** does not fit its slot without short calls ({app - head[name]['slot']:,} B too large): "
                      "`ZRH_SHORT_CALLS=0` (docs/short-calls.md) is no way back any more.", ""]
    lines += ["| Image | Base | Head | Change | Slot | Reserve | Left in the slot | Left above the reserve |",
              "|---|---:|---:|---:|---:|---:|---:|---:|"]
    details = []
    for name in sorted(set(base) | set(head)):
        b, h = base.get(name), head.get(name)
        if h is None:
            lines.append(f"| {name} | {b['app']:,} | (not built) | | {b['slot']:,} | {b.get('reserve', 0):,} | | |")
            continue
        slot, reserve = h["slot"], h.get("reserve", 0)
        left = slot - h["app"]
        above = f"{left - reserve:,}" if left >= reserve else f"**{left - reserve:,}**"
        was, change = (f"{b['app']:,}", signed(h["app"] - b["app"])) if b else ("—", "")
        lines.append(f"| {name} | {was} | {h['app']:,} | {change} | {slot:,} | {reserve:,} | {left:,} | {above} |")
        if not b:
            continue
        bo, ho = b.get("owners", {}), h.get("owners", {})
        moved = sorted(((ho.get(w, 0) - bo.get(w, 0), w) for w in set(bo) | set(ho)), key=lambda d: (-abs(d[0]), d[1]))
        moved = [(d, w) for d, w in moved if d][:owners]
        if moved:
            details += [f"<details><summary>{name}: owners that changed most</summary>", "",
                        "| Owner | Base | Head | Change |", "|---|---:|---:|---:|"]
            details += [f"| {w} | {bo.get(w, 0):,} | {ho.get(w, 0):,} | {signed(d)} |" for d, w in moved]
            details += ["", "</details>", ""]
    if not base:
        lines += ["", f"No size records of {base_label}: head only."]
    if long:
        lines += ["", "Without short calls (`ZRH_SHORT_CALLS=0`): " + "; ".join(
            f"{name} {app:,} B, {head[name]['slot'] - app:,} B left in the slot" for name, app in long.items()) + "."]
    lines += ["", "Bytes of the ESP app image; owners: image bytes (flash code and rodata, IRAM, DRAM data) by "
              "ESP-IDF component or Rust crate (tools/size-report.py).", ""]
    return "\n".join(lines + details)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("elf", nargs="?")
    ap.add_argument("build_dir", nargs="?")
    ap.add_argument("--top", type=int, default=40)
    ap.add_argument("--sym", type=int, default=0, help="also list the N largest symbols")
    ap.add_argument("--prefix", default="", help="only symbols of owners starting with this")
    ap.add_argument("--record", help="write the image's size record (JSON) here")
    ap.add_argument("--image", help="the record's image name")
    ap.add_argument("--app-bin", help="the ESP app image (its bytes)")
    ap.add_argument("--slot", type=int, help="the app slot's bytes")
    ap.add_argument("--reserve", type=int, default=0, help="bytes CI keeps free in the slot")
    ap.add_argument("--warn-below", type=int, default=0, help="warn in the summary with fewer bytes left in the slot")
    ap.add_argument("--long-calls-bin", help="the same ESP app image without short calls (docs/short-calls.md)")
    ap.add_argument("--growth-gate", nargs=2, metavar=("BASE_DIR", "HEAD_DIR"), help="fail when an image for 4 MB flash grew too much")
    ap.add_argument("--compare", nargs=2, metavar=("BASE_DIR", "HEAD_DIR"), help="compare two directories of records")
    ap.add_argument("--owners", type=int, default=8, help="owners listed per image with --compare")
    ap.add_argument("--base-label", default="the base", help="what the base is (--compare)")
    ap.add_argument("--save-owners", nargs=2, metavar=("OUT_JSON", "BUILD_DIR"),
                    help="write a build dir's symbol owners, for use instead of the build dir")
    a = ap.parse_args()
    if a.compare:
        print(compare(load_records(a.compare[0]), load_records(a.compare[1]), a.owners, a.base_label))
        return 0
    if a.growth_gate:
        over = grown(*map(load_records, a.growth_gate))
        for name, more, left in over:
            print(f"{name}: {more:,} B more than the base, over the {GROWTH_LIMIT:,} B a pull request may add; {left:,} B left in its slot")
        return 1 if over else 0
    if a.save_owners:
        chip, owner = build_owners(a.save_owners[1])
        if not owner:
            ap.error(f"no symbols in the archives of {a.save_owners[1]}")
        with open(a.save_owners[0], "w") as f:
            json.dump({"chip": chip, "owners": owner}, f, separators=(",", ":"))
        return 0
    if not a.elf:
        ap.error("an ELF or --compare")
    if a.record and not (a.image and a.app_bin and a.slot):
        ap.error("--record needs --image, --app-bin and --slot")
    build_dir = a.build_dir
    if not build_dir:
        cands = glob.glob(os.path.join(os.path.dirname(a.elf), "build", "esp-idf-sys-*", "out", "build"))
        build_dir = max(cands, key=os.path.getmtime) if cands else None
    if build_dir and build_dir.endswith(".json") and os.path.isfile(build_dir):
        chip, owner = load_owners(build_dir)
    else:
        chip, owner = build_owners(build_dir)
    secs = sections(a.elf)

    syms = []
    for line in run(NM, "-S", "--size-sort", a.elf).splitlines():
        f = line.split()
        if len(f) != 4:
            continue
        addr, size, name = int(f[0], 16), int(f[1], 16), f[3]
        section = next((s for s in secs if s[0] <= addr < s[1]), None)
        if section:
            _, end, region, section_name, loaded = section
            syms.append((addr, min(size, end - addr), name, region, loaded, section_name))
    rust = [s[2] for s in syms if s[2].startswith(RUST_PREFIXES)]
    dem = {}
    if rust:
        p = subprocess.run([CPPFILT], input="\n".join(rust), capture_output=True, text=True, check=True)
        dem = dict(zip(rust, p.stdout.splitlines()))

    # Overlapping symbols (aliases) are counted once.
    table = defaultdict(lambda: defaultdict(int))
    owner_image = defaultdict(int)
    per_sym = []
    for size, name, region, loaded in accounted_symbols(syms):
        if name in owner:
            who = owner[name]
        elif name in dem:
            who = "rust " + rust_crate(dem[name])
        else:
            who = "(no archive: " + ("rust?" if name.startswith("_") else "C?") + ")"
        table[who][region] += size
        if loaded:
            owner_image[who] += size
        per_sym.append((size, who, region, dem.get(name, name)))

    totals = defaultdict(int)
    image = 0
    for s, e, r, _, loaded in secs:
        totals[r] += e - s
        if loaded:
            image += e - s
    regions = [r for _, r in REGIONS if totals[r]]
    attributed = defaultdict(int)
    for who in table:
        for r in regions:
            attributed[r] += table[who][r]
    for r in regions:
        table["(unattributed)"][r] = totals[r] - attributed[r]

    owner_image["(unattributed)"] = image - sum(owner_image.values())
    rows = sorted(table.items(), key=lambda kv: -owner_image[kv[0]])
    hdr = f"{'owner':<44}" + "".join(f"{r:>13}" for r in regions) + f"{'image %':>9}"
    print(hdr)
    print("-" * len(hdr))
    for who, v in rows[: a.top]:
        img = owner_image[who]
        print(f"{who[:44]:<44}" + "".join(f"{v[r]:>13}" for r in regions) + f"{100 * img / image:>8.1f}%")
    rest = rows[a.top :]
    if rest:
        v = defaultdict(int)
        for _, x in rest:
            for r in regions:
                v[r] += x[r]
        img = sum(owner_image[who] for who, _ in rest)
        print(f"{f'({len(rest)} more)':<44}" + "".join(f"{v[r]:>13}" for r in regions) + f"{100 * img / image:>8.1f}%")
    print(f"{'total':<44}" + "".join(f"{totals[r]:>13}" for r in regions))
    print(f"ELF loadable payload: {image} B (ESP image headers/alignment are additional)")
    if a.record:
        with open(a.record, "w") as f:
            json.dump(record(a.image, os.path.getsize(a.app_bin), a.slot, a.reserve, owner_image, chip, a.warn_below,
                             os.path.getsize(a.long_calls_bin) if a.long_calls_bin else None), f, indent=1)
    if a.sym:
        print()
        for size, who, region, name in sorted((p for p in per_sym if p[1].startswith(a.prefix)), reverse=True)[: a.sym]:
            print(f"{size:>8} {region:<12} {who[:28]:<28} {name[:160]}")


if __name__ == "__main__":
    sys.exit(main())
