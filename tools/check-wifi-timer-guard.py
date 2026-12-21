#!/usr/bin/env python3
"""Check that an image's Wi-Fi driver arms its legacy timers through the
guard (firmware/components/wifi_timer_guard): ESP-IDF's adapters call
`__wrap_ets_timer_arm` and `__wrap_ets_timer_arm_us`, not ESP-IDF's
functions, and the wrappers are in the same section as those (IRAM).
`--wrap` only redirects calls between object files; without the component
the link succeeds and the guard is silently gone.

    tools/check-wifi-timer-guard.py <objdump> <elf>...
"""

from __future__ import annotations

import re
import subprocess
import sys

# Each adapter function and the function its call must reach (esp_wifi's
# esp_adapter.c, esp_coex's esp_coex_adapter.c).
CALLERS = {
    "timer_arm_wrapper": "__wrap_ets_timer_arm",
    "esp_coex_common_timer_arm_us_wrapper": "__wrap_ets_timer_arm_us",
}
FUNC = re.compile(r"^([0-9a-f]{8}) <([^>]+)>:$")
SECTION = re.compile(r"^Disassembly of section (\S+):$")
CALL = re.compile(r"\s(?:call0|call4|call8|call12|j|jal|jalr|call|tail)\s+.*<([^>+]+)(?:\+0x[0-9a-f]+)?>")


def functions(listing: str) -> dict[str, tuple[str, list[str]]]:
    """Each function of `objdump -d`: its section and the functions it calls directly."""
    out: dict[str, tuple[str, list[str]]] = {}
    section, name = "", None
    for line in listing.splitlines():
        if m := SECTION.match(line):
            section, name = m.group(1), None
        elif m := FUNC.match(line):
            name = m.group(2)
            out[name] = (section, [])
        elif name and (m := CALL.search(line)):
            out[name][1].append(m.group(1))
    return out


def check(listing: str) -> list[str]:
    """Problems in `objdump -d` output of an image with Wi-Fi."""
    funcs = functions(listing)
    problems = []
    for wrapper in sorted(set(CALLERS.values())):
        real = wrapper.removeprefix("__wrap_")
        if wrapper not in funcs:
            problems.append(f"{wrapper} not linked")
        elif real in funcs and funcs[wrapper][0] != funcs[real][0]:
            problems.append(f"{wrapper} in {funcs[wrapper][0]}, {real} in {funcs[real][0]}")
    for caller, wrapper in CALLERS.items():
        if caller not in funcs:
            problems.append(f"{caller} not found")
            continue
        calls = funcs[caller][1]
        if wrapper not in calls:
            problems.append(f"{caller} calls {', '.join(calls) or 'nothing'} directly, not {wrapper}")
    return problems


def main() -> None:
    if len(sys.argv) < 3:
        sys.exit(__doc__)
    objdump, *elfs = sys.argv[1:]
    failed = False
    for elf in elfs:
        listing = subprocess.run([objdump, "-d", elf], check=True, capture_output=True, text=True).stdout
        problems = check(listing)
        for p in problems:
            print(f"{elf}: {p}")
        if problems:
            failed = True
        else:
            print(f"{elf}: the Wi-Fi driver's timers are armed through the guard")
    if failed:
        sys.exit(1)


if __name__ == "__main__":
    main()
