#!/usr/bin/env bash
# The CI job `zdefc-wasm` (.github/workflows/ci.yml): zdefc WebAssembly build.
# ci.yml runs each step (tools/ci/zdefc-wasm.sh <step>), and so does the local pre-push check (docs/ci.md).
. "$(dirname "$0")/lib.sh"

step_build() {
  cargo build -p zdefc-wasm --profile wasm --target wasm32-unknown-unknown
}

step_bindgen_smoke() {
  need_cmd wasm-bindgen "(cargo install wasm-bindgen-cli, the version ci.yml installs)"
  need_cmd node
  wasm-bindgen --target nodejs --remove-name-section --remove-producers-section --out-dir target/zdefc-wasm-node target/wasm32-unknown-unknown/wasm/zdefc_wasm.wasm
  wasm-bindgen --target web --remove-name-section --remove-producers-section --out-dir target/zdefc-wasm-web target/wasm32-unknown-unknown/wasm/zdefc_wasm.wasm
  ls -l target/zdefc-wasm-web/zdefc_wasm_bg.wasm
  echo "gzip: $(gzip -9 -c target/zdefc-wasm-web/zdefc_wasm_bg.wasm | wc -c) B"
  node crates/zdefc-wasm/tests/smoke.js target/zdefc-wasm-node .
}

ci_main "$@"
