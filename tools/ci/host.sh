#!/usr/bin/env bash
# The CI job `host` (.github/workflows/ci.yml): hub-core, hub-ncp, hub-ota, hub-mqtt, hubctl (host tests).
# ci.yml runs each step (tools/ci/host.sh <step>), and so does the local pre-push check (docs/ci.md).
. "$(dirname "$0")/lib.sh"

step_test() {
  cargo test -p hub-core -p hub-update -p hub-vecmap -p hub-store -p hub-coord -p hub-ncp -p hub-ota -p hub-app -p hub-web -p hub-mqtt -p hub-matter -p hubctl -p hub-ezsp -p hub-znp -p hub-zigate
}

# The host core with zrh-lite's link (feature minimal-link: the minimal
# host's window of 4, spec 3.3).
step_test_hub_ncp_minimal_link() {
  cargo test -p hub-ncp --features minimal-link
}

step_hub_store_no_zrhp() {
  ! cargo tree -p hub-store -e normal | grep -q zigbee-zrhp
}

step_hub_coord_backend_neutral() {
  deps=$(cargo tree -p hub-coord -e normal --prefix none)
  if grep -E '^(zigbee-zrhp|hub-ncp|hub-store) ' <<<"$deps"; then exit 1; fi
}

step_hub_update_fmt_clippy() {
  cargo fmt -p hub-update -- --check
  cargo clippy -p hub-update --all-targets -- -D warnings
  deps=$(cargo tree -p hub-update -e normal --prefix none)
  if grep -E '^(hub-app|hub-devices|hub-ncp|hub-store|zdef|zigbee-zrhp) ' <<<"$deps"; then exit 1; fi
}

step_hub_ezsp_fmt_clippy() {
  cargo fmt -p hub-ezsp -- --check
  cargo clippy -p hub-ezsp --all-targets --all-features -- -D warnings
  deps=$(cargo tree -p hub-ezsp -e normal --prefix none)
  if grep -E '^(zigbee-zrhp|hub-ncp) ' <<<"$deps"; then exit 1; fi
}

step_hub_link() {
  cargo fmt -p hub-link -- --check
  cargo clippy -p hub-link --all-targets --all-features -- -D warnings
  cargo test -p hub-link --all-features
  deps=$(cargo tree -p hub-link -e normal --prefix none)
  if grep -E '^(zigbee-zrhp|hub-ncp|hub-ezsp|hub-znp|hub-zigate) ' <<<"$deps"; then exit 1; fi
}

step_hub_app_no_remote_radio() {
  cargo test -p hub-app --no-default-features --features zrhp,ezsp,ota-store,catalog-full
  deps=$(cargo tree -p hub-app --no-default-features --features zrhp,ezsp,znp,ota-store -e normal --prefix none)
  if grep -E '^hub-link ' <<<"$deps"; then exit 1; fi
}

step_hub_ezsp_core() {
  cargo test -p hub-ezsp --no-default-features
  deps=$(cargo tree -p hub-ezsp --no-default-features -e normal --prefix none)
  if [ "$(wc -l <<<"$deps")" -ne 1 ]; then echo "$deps"; exit 1; fi
}

step_hub_znp_fmt_clippy() {
  cargo fmt -p hub-znp -- --check
  cargo clippy -p hub-znp --all-targets --all-features -- -D warnings
  cargo clippy -p hub-znp --no-default-features --all-targets -- -D warnings
  deps=$(cargo tree -p hub-znp -e normal --prefix none)
  if grep -E '^(zigbee-zrhp|hub-ncp|hub-ezsp) ' <<<"$deps"; then exit 1; fi
}

step_hub_znp_core() {
  cargo test -p hub-znp --no-default-features
  deps=$(cargo tree -p hub-znp --no-default-features -e normal --prefix none)
  if [ "$(wc -l <<<"$deps")" -ne 1 ]; then echo "$deps"; exit 1; fi
}

# hub-zigate (ZiGate core, simulated Hub NCP image, ZiGate backend; the
# Linux daemon only): fmt, clippy, no other backend's dependency, and the
# core alone on std.
step_hub_zigate() {
  cargo fmt -p hub-zigate -- --check
  cargo clippy -p hub-zigate --all-targets --all-features -- -D warnings
  cargo clippy -p hub-zigate --no-default-features --all-targets -- -D warnings
  cargo test -p hub-zigate --no-default-features
  deps=$(cargo tree -p hub-zigate -e normal --prefix none)
  if grep -E '^(zigbee-zrhp|hub-ncp|hub-ezsp|hub-znp|hub-store) ' <<<"$deps"; then exit 1; fi
  deps=$(cargo tree -p hub-zigate --no-default-features -e normal --prefix none)
  if [ "$(wc -l <<<"$deps")" -ne 1 ]; then echo "$deps"; exit 1; fi
}

# hubctl enables `advanced`; the images without it build hub-mqtt alone.
step_hub_mqtt() {
  cargo test -p hub-mqtt
}

# The OTA server with streamed images only (feature `ota` without `ota-store`): the 4 MB
# images' hub-app (ZRHP, streamed OTA, no JSON migration reader, no health extras).
# Their catalog: on demand only, no bank or web tools code (feature
# catalog-full off): the no-slot goldens as with it, a larger hubdata's
# bank left alone; none of hub-devices' bank reader linked.
step_streamed_ota_4mb() {
  cargo test -p hub-ota --no-default-features && cargo test -p hub-app --no-default-features --features ota,zrhp
  if cargo tree -p hub-app --no-default-features --features ota,zrhp -e features -i hub-devices | grep -q 'hub-devices feature "bank"'; then exit 1; fi
}

# Backend selection (docs/coordinator-boundary.md §6): ZRHP with the
# remote radio and without OTA, an app without any backend, and no ZRHP
# code in what does not select it.
step_hub_app_zrhp_no_ota() {
  cargo test -p hub-app --no-default-features --features zrhp,remote-radio
  cargo build -p hub-app --no-default-features
}

step_no_backend_links() {
  for args in "-p hub-app --no-default-features" "-p hub-app --no-default-features --features ota-store" "-p hub-mqtt" "-p hub-ota"; do
    deps=$(cargo tree $args -e normal --prefix none)
    if grep -E '^(hub-ncp|zigbee-zrhp) ' <<<"$deps"; then echo "cargo tree $args"; exit 1; fi
  done
}

step_fmt_hub_ota() {
  cargo fmt -p hub-ota -- --check
}

step_clippy_hub_ota() {
  cargo clippy -p hub-ota --all-targets -- -D warnings
}

step_clippy_hub_ota_nodefault() {
  cargo clippy -p hub-ota --no-default-features --all-targets -- -D warnings
}

ci_main "$@"
