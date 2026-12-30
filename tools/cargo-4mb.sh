#!/usr/bin/env bash
# `cargo build --release` for firmware/hub's 4 MB images, with short calls in
# the Rust code (docs/short-calls.md: rustc's assembly goes through GNU as,
# the linked image is compared with the one LLVM's assembler gives). Called in
# firmware/hub with cargo's own arguments; used by every script that builds
# such an image, so that their sizes compare.
#   ZRH_SHORT_CALLS=0   without the step: rustc's own object, as the other images
#   ZRH_SHORT_CALLS_DEBUG=0   no debug information of the Rust code: the same
#   image, minutes sooner (CI's builds that only measure a size)
set -euo pipefail
tools="$(cd "$(dirname "$0")" && pwd)"
case "${ZRH_SHORT_CALLS:-1}" in
  0) exec cargo build --release "$@" ;;
  1) ;;
  *) echo "error: ZRH_SHORT_CALLS is 0 or 1" >&2; exit 2 ;;
esac
mark="$(python3 "$tools/short_calls.py" hash)"
exec cargo rustc --release --bin tbr-hub "$@" -- --emit=asm,link "-Clinker=$tools/short-calls-ldproxy" "-Clink-arg=$mark"
