#!/usr/bin/env bash
# The classic ESP32 updater's (zrh-safeboot) static internal RAM against its
# budget: .dram0.data + .dram0.bss come out of the heap its online install
# runs on (Wi-Fi, lwIP, a TLS session and the image's 4 KiB pieces; the
# release manifest streams through since 0.2.1). On the lab's classic ESP32
# (no PSRAM) zrh-safeboot 0.2.1 has 31.6 KB static, 182 KB heap free and a
# largest block of 110 592 B when the install starts (docs/safeboot.md,
# "Memory"). A change that takes more fails here, not on a deployed board.
#
#   tools/check-safeboot-ram.sh ELF [NAME]
#
# SIZE: xtensa-esp32-elf-size (default: the one in .embuild's ESP-IDF tools).
set -euo pipefail

# Static DRAM budget of the classic ESP32 updater (bytes).
SAFEBOOT_DRAM_MAX=${SAFEBOOT_DRAM_MAX:-40960}

elf=${1:?usage: $0 ELF [NAME]}
name=${2:-zrh-safeboot}
size=${SIZE:-$(find .embuild/espressif/tools -name xtensa-esp32-elf-size -type f 2>/dev/null | head -1)}
if [ -z "$size" ]; then
  echo "error: no xtensa-esp32-elf-size (set SIZE)" >&2
  exit 2
fi
sec() { "$size" -A "$elf" | awk -v s="$1" '$1 == s { print $2; f = 1 } END { if (!f) print 0 }'; }
data=$(sec .dram0.data)
bss=$(sec .dram0.bss)
ram=$((data + bss))
echo "$name: static internal DRAM $ram B (.dram0.data $data + .dram0.bss $bss) of $SAFEBOOT_DRAM_MAX B ($((SAFEBOOT_DRAM_MAX - ram)) left)"
if [ "$ram" -gt "$SAFEBOOT_DRAM_MAX" ]; then
  echo "error: $name takes more static DRAM than its budget: the online install's heap shrinks (tools/check-safeboot-ram.sh)" >&2
  exit 1
fi
