#!/usr/bin/env bash
# The CI job `miri` (.github/workflows/ci.yml): Miri (hubdata views, leases and the held bytes they hand out).
# ci.yml runs each step (tools/ci/miri.sh <step>), and so does the local pre-push check (docs/ci.md).
. "$(dirname "$0")/lib.sh"

# Stacked Borrows (Miri's default) and Tree Borrows: views of hubdata
# read while other regions are written (also from another thread), a
# compaction refused under a reader, owned and leased bytes.
step_miri() {
  for flags in "" "-Zmiri-tree-borrows"; do
    MIRIFLAGS="$flags" cargo miri test -p hub-devices --lib -- held
    MIRIFLAGS="$flags" cargo miri test -p hub-app --no-default-features --lib -- catalog::data catalog::local
  done
}

ci_main "$@"
