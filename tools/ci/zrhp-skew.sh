#!/usr/bin/env bash
# The CI job `zrhp-skew` (.github/workflows/ci.yml): ZRHP version skew (host vs pinned zigbee-rs NCPs).
# ci.yml runs each step (tools/ci/zrhp-skew.sh <step>), and so does the local pre-push check (docs/ci.md).
. "$(dirname "$0")/lib.sh"

step_build_ncps() {
  python3 tools/zrhp-skew/build-ncps.py
}

step_skew() {
  ZRHP_SKEW_NCPS=target/zrhp-skew/ncps.json cargo test -p hub-ncp --test zrhp_skew -- --ignored --nocapture
}

# zrh-lite's link (hub-ncp minimal-link: the minimal host's window of
# 4, spec 3.3) against the same NCPs.
step_skew_minimal_link() {
  ZRHP_SKEW_NCPS=target/zrhp-skew/ncps.json ZRHP_SKEW_REPORT=target/zrhp-skew/report-minimal-link.json cargo test -p hub-ncp --features minimal-link --test zrhp_skew -- --ignored --nocapture
}

step_report() {
  python3 tools/zrhp-skew/report.py target/zrhp-skew/report.json | tee -a "$GITHUB_STEP_SUMMARY"
  echo "#### zrh-lite's host (minimal-link)" | tee -a "$GITHUB_STEP_SUMMARY"
  python3 tools/zrhp-skew/report.py target/zrhp-skew/report-minimal-link.json | tee -a "$GITHUB_STEP_SUMMARY"
}

# ci.yml runs these after a failed step too (if: always()).
ALWAYS_STEPS="skew-minimal-link report"

ci_main "$@"
