#!/usr/bin/env bash
# The CI job `hub-app-ezsp` (.github/workflows/ci.yml): hub-app on the EZSP backend (NcpNv ownership, the suite on both backends).
# ci.yml runs each step (tools/ci/hub-app-ezsp.sh <step>), and so does the local pre-push check (docs/ci.md).
. "$(dirname "$0")/lib.sh"

# ZRHP (default) and EZSP: tests_backends runs on both simulated NCPs.
step_test_hub_app_ezsp() {
  cargo test -p hub-app --features ezsp
}

# An EZSP image's app: no ZRHP code.
step_test_hub_app_nodefault_ezsp() {
  cargo test -p hub-app --no-default-features --features ezsp
}

# The Dongle-M image's app: EZSP, the advanced console, the OTA store, the health extras, the full catalog.
step_test_donglem_app() {
  cargo test -p hub-app --no-default-features --features ezsp,advanced,ota-store,health-extras,catalog-full
}

# zrh-gw03's app (eWeLink ZB-GW03, the lite edition's EZSP image): EZSP, streamed OTA, the health
# extras, the devices' interview knowledge from their records (no PSRAM).
step_test_gw03_app() {
  cargo test -p hub-app --no-default-features --features ezsp,ota,cold-data,health-extras
}

step_ezsp_only_links() {
  deps=$(cargo tree -p hub-app --no-default-features --features ezsp -e normal --prefix none)
  grep -q '^hub-ezsp ' <<<"$deps"
  if grep -E '^(hub-ncp|zigbee-zrhp) ' <<<"$deps"; then exit 1; fi
}

step_hubctl_e2e() {
  cargo test -p hubctl --test automations_e2e
}

ci_main "$@"
