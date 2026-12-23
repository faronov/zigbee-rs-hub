#!/usr/bin/env bash
# The CI job `lite-retained` (.github/workflows/ci.yml): Lite retained heap per device (32-bit, wasm32 under wasmtime).
# ci.yml runs each step (tools/ci/lite-retained.sh <step>), and so does the local pre-push check (docs/ci.md).
. "$(dirname "$0")/lib.sh"

step_retained_heap() {
  need_cmd wasmtime "(v36, the last with WASI threads; ci.yml's WASMTIME_VERSION)"
  export CARGO_TARGET_WASM32_WASIP1_THREADS_RUNNER="wasmtime run -W threads=y -S threads=y --"
  for b in znp ezsp zrhp ezsp_import; do
    cargo test -p hub-app --no-default-features --features zrhp,znp,ezsp,ota,health-extras,cold-data,mem-bench \
      --test lite_retained --target wasm32-wasip1-threads -- --exact "$b" --nocapture
  done
}

ci_main "$@"
