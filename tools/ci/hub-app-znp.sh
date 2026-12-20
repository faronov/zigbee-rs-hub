#!/usr/bin/env bash
# The CI job `hub-app-znp` (.github/workflows/ci.yml): hub-app on the ZNP backend (Z-Stack 3.x.0, the suite on every backend).
# ci.yml runs each step (tools/ci/hub-app-znp.sh <step>), and so does the local pre-push check (docs/ci.md).
. "$(dirname "$0")/lib.sh"

# ZRHP (default), EZSP and ZNP: tests_backends and the migration
# tests run on the three simulated NCPs, plus the ZNP backup/restore
# round trip and stick reset tests.
step_test_hub_app_ezsp_znp() {
  cargo test -p hub-app --features ezsp,znp
}

# A ZNP image's app: no ZRHP or EZSP code.
step_test_hub_app_nodefault_znp() {
  cargo test -p hub-app --no-default-features --features znp
}

step_test_hub_app_nodefault_znp_advanced_ota_store() {
  cargo test -p hub-app --no-default-features --features znp,advanced,ota-store
}

# zrh-gw90's app (AVATTO GW90-TI): ZNP, the OTA image store and the full
# catalog without PSRAM (tests_catalog_setup: its 1 920 KiB catalog window).
step_test_gw90_app() {
  cargo test -p hub-app --no-default-features --features znp,ota-store,catalog-full,cold-data,health-extras
}

step_znp_only_links() {
  deps=$(cargo tree -p hub-app --no-default-features --features znp -e normal --prefix none)
  grep -q '^hub-znp ' <<<"$deps"
  if grep -E '^(hub-ncp|zigbee-zrhp|hub-ezsp) ' <<<"$deps"; then exit 1; fi
}

ci_main "$@"
