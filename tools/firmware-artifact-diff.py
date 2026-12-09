#!/usr/bin/env python3
"""Compare the firmware artifacts of two CI runs: is the firmware unchanged
apart from its build stamps?

    tools/firmware-artifact-diff.py [--verbose] BASE_DIR NEW_DIR

The evidence for changes that must not change firmware bytes (RFC 0001:
generated board profiles, sdkconfig fragments, partition tables). Download
the firmware artifacts of the two runs first, e.g. main's last run and the
PR's:

    for a in firmware donglem-firmware pr2-firmware gw90-firmware \\
             lite-firmware zbbp-firmware slzb06-firmware; do
      gh run download RUN -n "$a" -D "base/$a"
    done

Then compares everything both directories hold, by relative path:

- ELF files (recognised by their magic, with or without `.elf`): every
  allocated section's size, then its bytes. Differences are allowed only
  where every image differs from commit to commit: the build time and
  date of the app description (`.flash.appdesc`, `esp_app_desc_t.time`
  and `.date`) and the commit hash the hub stamps into its rodata
  (`ZRH_GIT_COMMIT`, firmware/espapp/build.rs: a run of hex digits, at
  least 7, on both sides). Anything else is a change.
- App images (`*-app.bin`): same size (their bytes differ with the stamps
  and the image's checksum and SHA-256; the ELFs above say whether the
  rest does).
- Partition tables (`*partitions.bin`, `*partition-table.bin`) and
  `*otadata.bin`: byte for byte.
- Bootloaders (`*bootloader.bin`): reported, never a change (ESP-IDF's
  build time is in them).

Exit status 0: only stamps differ (or nothing); 1: a change, listed;
2: bad arguments or nothing to compare.
"""

from __future__ import annotations

import argparse
import os
from pathlib import Path
import re
import struct
import sys

ELF_MAGIC = b"\x7fELF"
SHF_ALLOC = 0x2
SHT_NOBITS = 8
# esp_app_desc_t: magic, secure_version, reserv1[2], version[32],
# project_name[32], then time[16] at 0x50 and date[16] at 0x60.
APPDESC_STAMP = range(0x50, 0x70)
HEX = re.compile(rb"[0-9a-f]{7,}")


def is_elf(path: Path) -> bool:
    try:
        with open(path, "rb") as f:
            return f.read(4) == ELF_MAGIC
    except OSError:
        return False


def elf_sections(data: bytes) -> dict[str, bytes | int]:
    """Allocated sections of a 32- or 64-bit little-endian ELF: name ->
    contents, or size for sections without contents (`.bss`)."""
    if data[:4] != ELF_MAGIC or data[5] != 1:
        raise ValueError("not a little-endian ELF")
    if data[4] == 1:
        shoff, = struct.unpack_from("<I", data, 0x20)
        shentsize, shnum, shstrndx = struct.unpack_from("<HHH", data, 0x2E)
        fmt, fields = "<IIIIIIIIII", (0, 1, 2, 4, 5)
    elif data[4] == 2:
        shoff, = struct.unpack_from("<Q", data, 0x28)
        shentsize, shnum, shstrndx = struct.unpack_from("<HHH", data, 0x3A)
        fmt, fields = "<IIQQQQIIQQ", (0, 1, 2, 4, 5)
    else:
        raise ValueError("unknown ELF class")
    headers = []
    for i in range(shnum):
        h = struct.unpack_from(fmt, data, shoff + i * shentsize)
        headers.append(tuple(h[j] for j in fields))  # name, type, flags, offset, size
    strtab = headers[shstrndx]
    names = data[strtab[3] : strtab[3] + strtab[4]]
    out: dict[str, bytes | int] = {}
    for name_off, kind, flags, offset, size in headers:
        if not flags & SHF_ALLOC:
            continue
        name = names[name_off : names.index(b"\0", name_off)].decode()
        out[name] = size if kind == SHT_NOBITS else data[offset : offset + size]
    return out


def runs(a: bytes, b: bytes, gap: int = 8) -> list[tuple[int, int]]:
    """Ranges [start, end) of differing bytes, runs closer than `gap` joined."""
    out: list[tuple[int, int]] = []
    for i, (x, y) in enumerate(zip(a, b)):
        if x != y:
            if out and i - out[-1][1] < gap:
                out[-1] = (out[-1][0], i + 1)
            else:
                out.append((i, i + 1))
    return out


def in_hex_run(data: bytes, start: int, end: int) -> bool:
    """Whether [start, end) lies inside one run of at least 7 lower-case hex digits."""
    lo = max(0, start - 64)
    for m in HEX.finditer(data, lo, min(len(data), end + 64)):
        if m.start() <= start and end <= m.end():
            return True
    return False


def compare_elf(a: bytes, b: bytes) -> tuple[list[str], list[str]]:
    """(changes, stamps) between two ELFs."""
    sa, sb = elf_sections(a), elf_sections(b)
    changes: list[str] = []
    stamps: list[str] = []
    for name in sorted(set(sa) | set(sb)):
        x, y = sa.get(name), sb.get(name)
        if x is None or y is None:
            changes.append(f"{name}: only in {'base' if y is None else 'new'}")
            continue
        if isinstance(x, int) or isinstance(y, int):
            if x != y:
                changes.append(f"{name}: size {x if isinstance(x, int) else len(x)} -> {y if isinstance(y, int) else len(y)}")
            continue
        if len(x) != len(y):
            changes.append(f"{name}: size {len(x)} -> {len(y)}")
            continue
        for s, e in runs(x, y):
            what = f"{name} @{s:#x}..{e:#x}: {x[s:e]!r} -> {y[s:e]!r}"
            if name == ".flash.appdesc" and s in APPDESC_STAMP and e - 1 in APPDESC_STAMP:
                stamps.append(f"{what} (build time/date)")
            elif in_hex_run(x, s, e) and in_hex_run(y, s, e):
                stamps.append(f"{what} (commit hash)")
            else:
                changes.append(what)
    return changes, stamps


def files(root: Path) -> dict[str, Path]:
    return {str(p.relative_to(root)): p for p in sorted(root.rglob("*")) if p.is_file()}


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("base", type=Path)
    ap.add_argument("new", type=Path)
    ap.add_argument("--verbose", "-v", action="store_true", help="also list every stamp difference")
    args = ap.parse_args(argv)
    if not args.base.is_dir() or not args.new.is_dir():
        print("error: BASE_DIR and NEW_DIR must be directories", file=sys.stderr)
        return 2
    fa, fb = files(args.base), files(args.new)
    common = sorted(set(fa) & set(fb))
    compared = 0
    changed: list[str] = []
    for rel in common:
        pa, pb = fa[rel], fb[rel]
        name = os.path.basename(rel)
        if is_elf(pa) and is_elf(pb):
            compared += 1
            changes, stamps = compare_elf(pa.read_bytes(), pb.read_bytes())
            verdict = "CHANGED" if changes else ("stamps only" if stamps else "identical")
            print(f"elf   {rel}: {verdict}")
            for c in changes:
                print(f"      {c}")
                changed.append(f"{rel}: {c}")
            if args.verbose:
                for s in stamps:
                    print(f"      stamp {s}")
        elif name.endswith("-app.bin"):
            compared += 1
            a, b = pa.read_bytes(), pb.read_bytes()
            if len(a) != len(b):
                print(f"app   {rel}: size {len(a)} -> {len(b)}: CHANGED")
                changed.append(f"{rel}: size {len(a)} -> {len(b)}")
            else:
                n = sum(1 for x, y in zip(a, b) if x != y)
                print(f"app   {rel}: same size, {n} bytes differ (stamps, checksum, SHA-256)")
        elif name.endswith(("partitions.bin", "partition-table.bin", "otadata.bin")):
            compared += 1
            same = pa.read_bytes() == pb.read_bytes()
            print(f"bin   {rel}: {'identical' if same else 'CHANGED'}")
            if not same:
                changed.append(f"{rel}: bytes differ")
        elif name.endswith("bootloader.bin"):
            same = pa.read_bytes() == pb.read_bytes()
            print(f"boot  {rel}: {'identical' if same else 'differs (ESP-IDF build time; not compared)'}")
    for rel in sorted(set(fa) ^ set(fb)):
        if is_elf(fa.get(rel) or fb[rel]) or rel.endswith(("-app.bin", "partitions.bin", "partition-table.bin")):
            print(f"note  {rel}: only in {'base' if rel in fa else 'new'}")
    if compared == 0:
        print("error: no firmware files in common", file=sys.stderr)
        return 2
    print(f"{compared} files compared: " + (f"{len(changed)} changes" if changed else "only build stamps differ"))
    return 1 if changed else 0


if __name__ == "__main__":
    sys.exit(main())
