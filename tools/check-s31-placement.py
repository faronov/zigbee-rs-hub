#!/usr/bin/env python3
"""Check where the ESP32-S31 hub image (firmware/s31hub, step H4) put what
the in-process zigbee-rs NCP needs in a particular memory:

- esp-idf-radio's 802.15.4 driver callbacks (`esp_idf_radio::shared::on_*`,
  `.iram1.zrs_idf_*`) in `.iram0.text` (internal SRAM), and in their code
  no reference outside internal SRAM other than
  `esp_ieee802154_receive_handle_done` (ESP-IDF's own, in flash: the
  interrupt is not IRAM-safe in v6.1.1 anyway), `esp_timer_start_once`
  (the wake-up of a parked PHY future; it must itself be in `.iram0.text`,
  ESP-IDF's `CONFIG_ESP_TIMER_IN_IRAM`) and themselves;
- the state they touch (`SHARED`, `TX_FRAME`, `.dram1.zrs_idf_*`) in
  internal SRAM data (`.dram0.data`/`.dram0.bss`);
- the NCP's composed objects (`ncp::stack::{PROFILE, DEVICE, SECURITY, APP,
  GREEN_POWER, PORT, NCP}`, `.ext_ram.bss.zrs_ncp_*`) in PSRAM
  (`.ext_ram.bss`).

The hub-side counterpart of zigbee-rs's tools/check-idf-radio-iram.sh (that
one checks the crate's object code; this one the linked image). Prints the
addresses and sizes (the placement evidence), and the static internal RAM
and PSRAM.

    tools/check-s31-placement.py <riscv32-esp-elf tools dir> <elf> [esp32s31|esp32c5]

The ESP32-C5 spike (firmware/c5hub) shares the S31's in-process NCP; the
chip argument selects its memory map (default esp32s31).
"""

from __future__ import annotations

import re
import subprocess
import sys
from pathlib import Path

CALLBACKS = ("on_rx_done", "on_rx_sfd_done", "on_tx_done", "on_tx_failed", "on_tx_sfd_done", "on_ed_done",
             "on_enh_ack_generator")
RADIO_DATA = ("SHARED", "TX_FRAME")
SLOTS = ("PROFILE", "DEVICE", "SECURITY", "APP", "GREEN_POWER", "PORT", "NCP")
# What a callback may reference besides internal SRAM.
ALLOWED_OUTSIDE = ("esp_ieee802154_receive_handle_done",)
# ESP-IDF functions a callback may call when they are in `.iram0.text`.
ALLOWED_IN_IRAM = ("esp_timer_start_once",)
# Internal SRAM and PSRAM on the ESP32-S31 (ESP-IDF v6.1.1
# components/esp_system/ld/esp32s31/memory.ld.in: sram_seg, extern_ram_seg).
SRAM = (0x2F00_0000, 0x3000_0000)
PSRAM = (0x5000_0000, 0x6000_0000)
# The ESP32-C5 (components/esp_system/ld/esp32c5/memory.ld.in, soc.h):
# internal SRAM 0x40800000..0x40860000 (SOC_DRAM_LOW/HIGH); PSRAM is mapped
# through the cache in the window it shares with the flash
# (SOC_EXTRAM_DATA_LOW/HIGH), so `.ext_ram.bss` itself tells PSRAM apart.
MAPS = {"esp32s31": (SRAM, PSRAM), "esp32c5": ((0x4080_0000, 0x4086_0000), (0x4200_0000, 0x4400_0000))}
# A legacy-mangled Rust path's segments: `_ZN` (len name)* `17h<hash>E`.
SEGMENT = re.compile(r"(\d+)")
REF = re.compile(r"\b([0-9a-f]{8}) <([^>]+)>")


def demangle_path(sym: str) -> list[str]:
    """The path segments of a legacy-mangled Rust symbol (`[]` if not one)."""
    if not sym.startswith("_ZN"):
        return []
    rest, out = sym[3:], []
    while rest and rest[0].isdigit():
        n = int(SEGMENT.match(rest).group(1))
        start = len(str(n))
        out.append(rest[start:start + n])
        rest = rest[start + n:]
    return out[:-1] if out and re.fullmatch(r"h[0-9a-f]{16}", out[-1]) else out


def sections(readelf: str) -> dict[str, tuple[int, int]]:
    """`readelf -S -W` output: section name -> (address, size)."""
    out = {}
    for line in readelf.splitlines():
        m = re.match(r"\s*\[\s*\d+\]\s+(\S+)\s+\S+\s+([0-9a-f]+)\s+[0-9a-f]+\s+([0-9a-f]+)", line)
        if m:
            out[m.group(1)] = (int(m.group(2), 16), int(m.group(3), 16))
    return out


def symbols(nm: str) -> dict[tuple[str, ...], tuple[int, int, str]]:
    """`nm -S` output: demangled path -> (address, size, mangled name)."""
    out = {}
    for line in nm.splitlines():
        parts = line.split()
        if len(parts) == 4:
            path = tuple(demangle_path(parts[3]))
            if path:
                out[path] = (int(parts[0], 16), int(parts[1], 16), parts[3])
    return out


def inside(addr: int, size: int, region: tuple[int, int]) -> bool:
    return region[0] <= addr and addr + size <= region[1]


def find(syms, suffix: tuple[str, ...]):
    hits = [(p, v) for p, v in syms.items() if p[-len(suffix):] == suffix]
    return hits[0][1] if len(hits) == 1 else None


def check(secs, syms, disassemble, sram=SRAM, psram=PSRAM) -> tuple[list[str], list[str]]:
    """Problems and report lines. `disassemble(start, stop)`: objdump -d text."""
    problems, report = [], []

    def section(name):
        if name not in secs:
            problems.append(f"no {name} section")
            return (0, 0)
        a, n = secs[name]
        return (a, a + n)

    iram = section(".iram0.text")
    dram = (section(".dram0.data")[0], section(".dram0.bss")[1])
    ext = section(".ext_ram.bss")
    for name, r, (lo, hi), region in ((".iram0.text", iram, sram, "internal SRAM"),
                                      (".dram0", dram, sram, "internal SRAM"), (".ext_ram.bss", ext, psram, "PSRAM")):
        if r != (0, 0) and not (lo <= r[0] and r[1] <= hi):
            problems.append(f"{name} 0x{r[0]:08x}..0x{r[1]:08x} is not in {region}")
    data = {}
    for name in RADIO_DATA:
        hit = find(syms, ("esp_idf_radio", "shared", name))
        if hit is None:
            problems.append(f"esp_idf_radio::shared::{name}: not found (or found twice)")
            continue
        addr, size, _ = hit
        data[name] = (addr, addr + size)
        ok = inside(addr, size, dram)
        report.append(f"radio data   {name:<22} 0x{addr:08x} {size:>6} B  {'internal' if ok else 'NOT internal'}")
        if not ok:
            problems.append(f"esp_idf_radio::shared::{name} at 0x{addr:08x} is not in .dram0 (internal SRAM)")
    for name in CALLBACKS:
        hit = find(syms, ("esp_idf_radio", "shared", name))
        if hit is None:
            problems.append(f"esp_idf_radio::shared::{name}: not found (or found twice)")
            continue
        addr, size, mangled = hit
        ok = inside(addr, size, iram)
        report.append(f"radio ISR    {name:<22} 0x{addr:08x} {size:>6} B  {'IRAM' if ok else 'NOT IRAM'}")
        if not ok:
            problems.append(f"esp_idf_radio::shared::{name} at 0x{addr:08x} is not in .iram0.text")
            continue
        for line in disassemble(addr, addr + size).splitlines():
            for m in REF.finditer(line.split(":", 1)[-1]):
                target, label = int(m.group(1), 16), m.group(2)
                if target < 0x2000_0000:
                    continue  # a small constant objdump labels with a CSR name
                base = label.split("+")[0]
                if addr <= target < addr + size or base in ALLOWED_OUTSIDE:
                    continue
                if base in ALLOWED_IN_IRAM:
                    if not iram[0] <= target < iram[1]:
                        problems.append(f"{name} calls {base} at 0x{target:08x}: not in .iram0.text "
                                        "(CONFIG_ESP_TIMER_IN_IRAM)")
                    continue
                if any(lo <= target < hi for lo, hi in data.values()):
                    continue
                problems.append(f"{name} references {label} (0x{target:08x}): not the radio's internal data")
    for name in SLOTS:
        hit = find(syms, ("ncp", "stack", name))
        if hit is None:
            problems.append(f"ncp::stack::{name}: not found (or found twice)")
            continue
        addr, size, _ = hit
        ok = inside(addr, size, ext)
        report.append(f"NCP slot     {name:<22} 0x{addr:08x} {size:>6} B  {'PSRAM' if ok else 'NOT PSRAM'}")
        if not ok:
            problems.append(f"ncp::stack::{name} at 0x{addr:08x} is not in .ext_ram.bss (PSRAM)")
    return problems, report


def main() -> None:
    if len(sys.argv) not in (3, 4) or sys.argv[3:] and sys.argv[3] not in MAPS:
        sys.exit(__doc__)
    tools, elf = Path(sys.argv[1]), sys.argv[2]
    sram, psram = MAPS[sys.argv[3] if len(sys.argv) == 4 else "esp32s31"]

    def run(tool, *args):
        return subprocess.run([str(tools / f"riscv32-esp-elf-{tool}"), *args], check=True, capture_output=True,
                              text=True).stdout

    secs = sections(run("readelf", "-S", "-W", elf))
    syms = symbols(run("nm", "-S", elf))
    problems, report = check(
        secs, syms,
        lambda a, b: run("objdump", "-d", "--no-show-raw-insn", f"--start-address=0x{a:x}", f"--stop-address=0x{b:x}",
                         elf), sram, psram)
    heap = next((int(l.split()[0], 16) for l in run("nm", elf).splitlines() if l.endswith(" _heap_start")), None)
    for line in report:
        print(line)
    if heap is not None:
        print(f"static internal RAM (_heap_start - 0x{sram[0]:08x}): {heap - sram[0]} B")
    if ".ext_ram.bss" in secs:
        print(f"static PSRAM (.ext_ram.bss): {secs['.ext_ram.bss'][1]} B")
    for p in problems:
        print(f"error: {p}", file=sys.stderr)
    if problems:
        sys.exit(1)
    print("placement OK: radio callbacks in IRAM touching only internal data, the NCP's slots in PSRAM")


if __name__ == "__main__":
    main()
