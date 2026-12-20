# Shared by the CI jobs' scripts, tools/ci/<job>.sh (docs/ci.md, "The jobs'
# scripts"). A job's script holds what its steps run, one `step_<name>`
# function per step of .github/workflows/ci.yml: the workflow runs
# `tools/ci/<job>.sh <step>` in each of them (after its checkout, toolchain
# and cache steps), tools/precheck runs them all on a developer's machine.
#
#   tools/ci/<job>.sh --list         # its steps in order (" always": run after a failure too)
#   tools/ci/<job>.sh <step>...      # each in a process of its own, as CI runs them
#
# A step runs from the repository's root with `bash -e`, as GitHub's run
# steps (no pipefail: `cargo tree | grep -q` closes the pipe early), on
# Linux in CI and on macOS's bash 3.2 too (no GNU-only options: fsize, not
# `stat -c`). Exit status 77: skipped on this machine (a tool or OS it needs;
# in CI, where everything is installed, that is a failure).
set -e

SELF="$(cd "$(dirname "$0")" && pwd)/$(basename "$0")"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$ROOT"

# What GitHub defines (a local run writes no job summary unless asked to).
: "${GITHUB_STEP_SUMMARY:=/dev/null}"
: "${GITHUB_SHA:=$(git rev-parse HEAD)}"
export GITHUB_STEP_SUMMARY GITHUB_SHA
# Xtensa Rust: espup's `esp` in CI; tools/precheck names the local toolchain
# of the version ci.yml installs (ZRH_ESP_TOOLCHAIN).
ESP_TOOLCHAIN="${ZRH_ESP_TOOLCHAIN:-esp}"

in_ci() { [ "${CI:-}" = true ]; }

# A file's size in bytes (GNU and BSD).
fsize() { wc -c <"$1" | tr -d ' '; }

# SHA-256 lines on stdin checked (sha256sum's format).
sha256_check() {
  if command -v sha256sum >/dev/null; then sha256sum -c; else shasum -a 256 -c; fi
}

# Not for this run (a matrix entry it does not apply to): done in CI, skipped locally.
skip_step() {
  echo "not run: $*"
  if in_ci; then exit 0; fi
  exit 77
}

# A tool the step needs: in CI a failure without it, locally the step is skipped.
need() {
  local why=$1
  if in_ci; then echo "::error::missing: $why"; exit 1; fi
  echo "skipped locally: needs $why"
  exit 77
}
need_cmd() { command -v "$1" >/dev/null || need "$1 on PATH $2"; }
need_linux() { [ "$(uname -s)" = Linux ] || need "Linux $1"; }

# esptool 5 (`image-info`, `merge-bin`): installed in CI, the local one checked.
need_esptool() {
  if in_ci; then pip install --quiet "esptool>=5,<6"; return; fi
  esptool version 2>/dev/null | grep -q '^v\{0,1\}5\.' || need "esptool 5 (pip install 'esptool>=5,<6')"
}

# zig and cargo-zigbuild for the static musl binaries (tools/build-linux.sh). Locally on
# Linux only (zig 0.17's `zig cc` hung on macOS 15; ZRH_LOCAL_ZIGBUILD=1 tries anyway).
need_zigbuild() {
  if in_ci; then pip install --quiet "ziglang==0.17.1" "cargo-zigbuild==0.24.1"; return; fi
  [ "$(uname -s)" = Linux ] || [ "${ZRH_LOCAL_ZIGBUILD:-}" = 1 ] || need "Linux for the static musl build (ZRH_LOCAL_ZIGBUILD=1: try zig here)"
  command -v cargo-zigbuild >/dev/null && { command -v zig >/dev/null || python3 -c 'import ziglang' 2>/dev/null; } ||
    need "cargo-zigbuild and zig (pip install 'ziglang==0.17.1' 'cargo-zigbuild==0.24.1')"
}

ccache_stats() {
  if command -v ccache >/dev/null; then ccache --show-stats; fi
}

ci_steps() {
  local s
  for s in $(sed -n 's/^step_\([a-z0-9_]*\)() {$/\1/p' "$SELF" | tr _ -); do
    case " ${ALWAYS_STEPS:-} " in *" $s "*) echo "$s always" ;; *) echo "$s" ;; esac
  done
}

ci_main() {
  case "${1:-}" in
    --list) ci_steps; return ;;
    "" | -h | --help)
      echo "usage: $0 --list | <step>..."
      ci_steps | sed 's/^/  /'
      [ -n "${1:-}" ]
      return
      ;;
  esac
  if [ $# -gt 1 ]; then
    local s
    for s in "$@"; do bash "$SELF" "$s"; done
    return
  fi
  local fn
  fn="step_$(echo "$1" | tr - _)"
  if ! declare -F "$fn" >/dev/null; then
    echo "$0: no step $1 (--list)" >&2
    exit 2
  fi
  "$fn"
}
