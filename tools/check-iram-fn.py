#!/usr/bin/env python3
"""Check that a function an image runs with the flash caches off is safe
there: its code is in IRAM, it calls nothing directly (only through the
pointers it is given) and loads no constant (`l32r`: the literal, and what
it may point to, could be in flash; the function takes everything it needs
as arguments).
`firmware/gateway` `lines::write_with_flash_idle` drives the GW90-TI's
radio reset between two flash transfers, inside ESP-IDF's flash guard.

    tools/check-iram-fn.py <xtensa objdump> <elf> <symbol substring>
"""

from __future__ import annotations

import re
import subprocess
import sys

# The classic ESP32's instruction RAM (IRAM0, its cached region excluded).
IRAM = (0x4007_0000, 0x400A_0000)
DIRECT_CALL = re.compile(r"\s(call0|call4|call8|call12|j\.l)\s")
L32R = re.compile(r"\sl32r\s")


def check(listing: str, symbol: str) -> list[str]:
    """Problems in `objdump -d` output for the function whose name contains `symbol`."""
    lines = listing.splitlines()
    starts = [i for i, l in enumerate(lines) if re.match(r"^[0-9a-f]{8} <.*>:$", l) and symbol in l]
    if len(starts) != 1:
        return [f"{symbol}: {len(starts)} functions found, expected one"]
    head = lines[starts[0]]
    addr = int(head.split()[0], 16)
    problems = []
    if not IRAM[0] <= addr < IRAM[1]:
        problems.append(f"{head}: not in IRAM (0x{addr:08x})")
    body = []
    for line in lines[starts[0] + 1:]:
        if not line.strip() or line.strip() == "...":
            break
        body.append(line)
    if not any("retw" in l or "ret" in l.split() for l in body):
        problems.append(f"{head}: no return found in its code")
    for line in body:
        if DIRECT_CALL.search(line):
            problems.append(f"direct call (its target may be in flash): {line.strip()}")
        if L32R.search(line):
            problems.append(f"a constant loaded (l32r): {line.strip()}")
    return problems


def main() -> None:
    if len(sys.argv) != 4:
        sys.exit(__doc__)
    objdump, elf, symbol = sys.argv[1:]
    listing = subprocess.run([objdump, "-d", "-C", elf], check=True, capture_output=True, text=True).stdout
    problems = check(listing, symbol)
    for p in problems:
        print(p)
    if problems:
        sys.exit(1)
    print(f"{symbol}: in IRAM, no direct call, no constant loaded")


if __name__ == "__main__":
    main()
