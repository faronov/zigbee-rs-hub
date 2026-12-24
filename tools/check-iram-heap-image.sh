#!/usr/bin/env bash
# An image with the IRAM heap (docs/iram-heap.md), after its build: tools/check-iram-heap-image.sh <crate> [<target dir>]
#
#   - the compiler flags remove S32C1I and the FPU from the target, and firmware/<crate> builds with them;
#   - nothing in the linked image corrupts data in IRAM (tools/check-iram-heap.py);
#   - that scan works: it finds both in each function of the control, Rust built without the flags;
#   - the one Rust function that runs with the flash caches off is in IRAM, calls and loads nothing.
#
# ESP_TOOLCHAIN: the Xtensa Rust toolchain (default `esp`).
set -euo pipefail
cd "$(dirname "$0")/.."
crate=$1 target=${2:-target} esp="${ESP_TOOLCHAIN:-esp}"

default=$(rustc +"$esp" --print cfg --target xtensa-esp32-espidf)
flagged=$(rustc +"$esp" --print cfg --target xtensa-esp32-espidf -C target-feature=-s32c1i,-fp 2>/dev/null)
for f in s32c1i fp; do
  grep -qx "target_feature=\"$f\"" <<<"$default" || { echo "the target has no $f any more"; exit 1; }
  if grep -qx "target_feature=\"$f\"" <<<"$flagged"; then echo "-$f did not remove the feature"; exit 1; fi
done
grep -q '^rustflags = .*"target-feature=-s32c1i,-fp"' "firmware/$crate/.cargo/config.toml" || { echo "firmware/$crate builds without -s32c1i,-fp"; exit 1; }

od="$(find .embuild/espressif/tools -name xtensa-esp32-elf-objdump -type f -print -quit)"
elf="$target/xtensa-esp32-espidf/release/zrh-$crate"
tools/check-iram-heap.py "$od" "$elf"
cargo +"$esp" rustc -q --release -Zbuild-std=core --target xtensa-esp32-none-elf --manifest-path tools/s32c1i-control/Cargo.toml --target-dir target/s32c1i-control -- --emit=obj -Zfunction-sections=no
tools/check-iram-heap.py --control "$od" target/s32c1i-control/xtensa-esp32-none-elf/release/deps/s32c1i_control-*.o
tools/check-iram-fn.py "$od" "$elf" 'zrh_gateway::lines::write_with_flash_idle'
