#!/usr/bin/env bash
# The CI job `zdef` (.github/workflows/ci.yml): zdef + zdefc (host tests, clippy, fmt).
# ci.yml runs each step (tools/ci/zdef.sh <step>), and so does the local pre-push check (docs/ci.md).
. "$(dirname "$0")/lib.sh"

step_fmt() {
  cargo fmt -p zdef -p zdefc -p zdefc-wasm -- --check
}

step_clippy() {
  cargo clippy -p zdef -p zdefc -p zdefc-wasm --all-targets -- -D warnings
}

step_test() {
  cargo test -p zdef -p zdefc
}

step_examples() {
  cargo run -q -p zdefc -- check definitions/examples
  cargo run -q -p zdefc -- measure definitions/examples
}

ci_main "$@"
