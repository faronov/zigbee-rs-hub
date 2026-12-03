#!/usr/bin/env python3
"""Moves a Thread BR S3 from the 4 MB tables of 0.4.x (one factory app,
hubdata 1 MiB at 0x300000, nvs 24 KiB) to the 4 MB safeboot layout
(docs/safeboot.md): from a full flash backup (hwlab `flash backup`), the
parts that keep the hub's settings and data at their new places.

    s3_relayout.py BACKUP.bin OUT_DIR [--python PY]

Writes into OUT_DIR:

- `nvs.bin` (20 KiB, for 0x9000): a fresh NVS with the hub's namespace
  (`hub`: the API token, the boot mode, Wi-Fi, MQTT, the radio setting)
  read from the old one. The table's smaller nvs would cut the old one's
  last page; the Wi-Fi driver's and PHY's own keys are not kept (they
  come back by themselves).
- `hubdata.bin` (256 KiB, for 0x3C0000): the host store journal, the
  catalog's state and manifest (the first 160 KiB, at the same offsets)
  and the fetched definitions (old local area at 672 KiB, new at 160
  KiB). The converter banks and the web tools have no room on 4 MB: the
  catalog is on demand only.
- `parts.txt`: offset and file of each part.

Only a backup with the exact 0.4.x 4 MB partition table is moved; a board
already on the safeboot table is reported as such, any other table is
refused (moving from it would put app code into the journal).

Install 0.5.0's 4 MB app with the parts: the journal holds 0.4.x's JSON
device records, which only an image with the JSON reader (`json-migration`)
stores compact (its first registry sweep, 30 s after the start); the later
4 MB images have no reader and keep such records unread. Update from there
once 0.5.0 has run a minute with the network up.

The NVS image is made by ESP-IDF's generator (`esp_idf_nvs_partition_gen`,
in the .embuild Python environment, or `--python`).
"""

import argparse
import csv
import io
import os
import struct
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
OLD_NVS = (0x9000, 0x6000)
OLD_HUBDATA = (0x300000, 0x100000)
NEW_NVS = (0x9000, 0x5000)
NEW_HUBDATA = (0x3C0000, 0x40000)
KIB = 1024
# (old offset in hubdata, new offset, size): journal + catalog state + manifest; local definitions.
HUBDATA_MOVES = [(0, 0, 160 * KIB), (672 * KIB, 160 * KIB, 64 * KIB)]
SECTOR = 4096
NS = "hub"
PT_OFFSET = 0x8000
# (label, type, subtype, offset, size): the 0.4.x 4 MB table (the only one this moves from) and the
# safeboot table (firmware/hub/partitions-4mb.csv: already moved).
OLD_TABLE = [("nvs", 1, 2, 0x9000, 0x6000), ("phy_init", 1, 1, 0xF000, 0x1000), ("factory", 0, 0, 0x10000, 0x2E0000),
             ("coredump", 1, 3, 0x2F0000, 0x10000), ("hubdata", 1, 0x40, 0x300000, 0x100000)]
NEW_TABLE = [("nvs", 1, 2, 0x9000, 0x5000), ("otadata", 1, 0, 0xE000, 0x2000), ("safeboot", 0, 0, 0x10000, 0xD0000),
             ("app", 0, 0x10, 0xE0000, 0x2E0000), ("hubdata", 1, 0x40, 0x3C0000, 0x40000)]

PAGE_ACTIVE, PAGE_FULL = 0xFFFFFFFE, 0xFFFFFFFC
T_U8, T_I8, T_U16, T_I16, T_U32, T_I32, T_U64, T_I64, T_STR = 0x01, 0x11, 0x02, 0x12, 0x04, 0x14, 0x08, 0x18, 0x21
INTS = {T_U8: ("u8", "<B"), T_I8: ("i8", "<b"), T_U16: ("u16", "<H"), T_I16: ("i16", "<h"),
        T_U32: ("u32", "<I"), T_I32: ("i32", "<i"), T_U64: ("u64", "<Q"), T_I64: ("i64", "<q")}


class Refused(Exception):
    pass


def nvs_entries(part: bytes) -> list[tuple[int, int, str, str, object]]:
    """(page seq, namespace index, key, type, value) of the written integer and string entries,
    and the namespace table as (seq, 0, name, "u8", index)."""
    out = []
    for p in range(len(part) // SECTOR):
        page = part[p * SECTOR:(p + 1) * SECTOR]
        state, seq = struct.unpack_from("<II", page, 0)
        if state not in (PAGE_ACTIVE, PAGE_FULL):
            continue
        bitmap = page[32:64]
        i = 0
        while i < 126:
            if (bitmap[i // 4] >> ((i % 4) * 2)) & 3 != 2:  # not written
                i += 1
                continue
            e = page[64 + i * 32:64 + (i + 1) * 32]
            ns, ty, span = e[0], e[1], max(e[2], 1)
            key = e[8:24].split(b"\0", 1)[0].decode(errors="replace")
            if ty in INTS:
                out.append((seq, ns, key, INTS[ty][0], struct.unpack_from(INTS[ty][1], e, 24)[0]))
            elif ty == T_STR:
                size = struct.unpack_from("<H", e, 24)[0]
                data = page[64 + (i + 1) * 32:64 + (i + 1) * 32 + size]
                out.append((seq, ns, key, "string", data.rstrip(b"\0").decode(errors="replace")))
            i += span
    return out


def hub_settings(part: bytes) -> dict[str, tuple[str, object]]:
    """The `hub` namespace's keys (the newest copy of each): key -> (type, value)."""
    entries = sorted(nvs_entries(part), key=lambda x: x[0])
    index = {k: v for _, ns, k, _, v in entries if ns == 0}
    if NS not in index:
        raise Refused("no `hub` namespace in the old NVS")
    hub = index[NS]
    return {k: (t, v) for _, ns, k, t, v in entries if ns == hub}


def nvs_csv(settings: dict[str, tuple[str, object]]) -> str:
    f = io.StringIO()
    w = csv.writer(f, lineterminator="\n")
    w.writerow(["key", "type", "encoding", "value"])
    w.writerow([NS, "namespace", "", ""])
    for k, (t, v) in sorted(settings.items()):
        w.writerow([k, "data", t, v])
    return f.getvalue()


def moved_hubdata(old: bytes) -> bytes:
    """The 4 MB safeboot layout's hubdata from the 0.4.x one."""
    new = bytearray(b"\xff" * NEW_HUBDATA[1])
    for src, dst, size in HUBDATA_MOVES:
        new[dst:dst + size] = old[src:src + size]
    return bytes(new)


def partition_table(flash: bytes) -> list[tuple[str, int, int, int, int]]:
    """The partition table at 0x8000 as (label, type, subtype, offset, size) entries."""
    out = []
    for at in range(PT_OFFSET, PT_OFFSET + 0xC00, 32):
        e = flash[at:at + 32]
        if e[:2] != b"\xaa\x50":  # the end (0xFFFF) or the MD5 entry (0xEBEB)
            break
        ty, sub, off, size = struct.unpack_from("<BBII", e, 2)
        out.append((e[12:28].split(b"\0")[0].decode(errors="replace"), ty, sub, off, size))
    return out


def check_table(flash: bytes) -> None:
    """Refuses any backup but one with the exact 0.4.x 4 MB table: copying from another layout would put
    app code into the journal (and the parts would overwrite the real journal at 0x3C0000)."""
    table = partition_table(flash)
    if table == NEW_TABLE:
        raise Refused("already migrated: the backup has the safeboot table (firmware/hub/partitions-4mb.csv)")
    if table != OLD_TABLE:
        shown = ", ".join(f"{label} {off:#x}/{size:#x}" for label, _, _, off, size in table) or "none"
        raise Refused(f"not the 0.4.x 4 MB table (nvs, phy_init, factory, coredump, hubdata 1 MiB at 0x300000): {shown}")


def default_python() -> str:
    envs = sorted((ROOT / ".embuild/espressif/python_env").glob("idf*_env/bin/python"))
    return str(envs[-1]) if envs else sys.executable


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("backup")
    ap.add_argument("out")
    ap.add_argument("--python", default=default_python(), help="a Python with esp_idf_nvs_partition_gen")
    a = ap.parse_args(argv)
    try:
        flash = Path(a.backup).read_bytes()
        if len(flash) != 4 << 20:
            raise Refused(f"{a.backup}: {len(flash)} B, a 4 MB backup expected")
        check_table(flash)
        out = Path(a.out)
        out.mkdir(parents=True, exist_ok=True)
        old_nvs = flash[OLD_NVS[0]:OLD_NVS[0] + OLD_NVS[1]]
        settings = hub_settings(old_nvs)
        csv_path = out / "nvs.csv"
        fd = os.open(csv_path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        with os.fdopen(fd, "w") as f:
            f.write(nvs_csv(settings))
        nvs = out / "nvs.bin"
        subprocess.run([a.python, "-m", "esp_idf_nvs_partition_gen", "generate", str(csv_path), str(nvs), hex(NEW_NVS[1])],
                       check=True, stdout=subprocess.DEVNULL)
        csv_path.unlink()
        os.chmod(nvs, 0o600)
        hubdata = out / "hubdata.bin"
        hubdata.write_bytes(moved_hubdata(flash[OLD_HUBDATA[0]:OLD_HUBDATA[0] + OLD_HUBDATA[1]]))
        os.chmod(hubdata, 0o600)
        (out / "parts.txt").write_text(f"{NEW_NVS[0]:#x} nvs.bin\n{NEW_HUBDATA[0]:#x} hubdata.bin\n")
        print(f"s3_relayout: nvs keys kept: {', '.join(sorted(settings))}; hubdata {len(HUBDATA_MOVES)} areas moved", file=sys.stderr)
        return 0
    except (Refused, OSError, subprocess.CalledProcessError) as e:
        print(f"s3_relayout: {e}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
