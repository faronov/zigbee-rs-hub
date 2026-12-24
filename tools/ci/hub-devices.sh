#!/usr/bin/env bash
# The CI job `hub-devices` (.github/workflows/ci.yml): hub-devices (engine host tests, clippy, fmt).
# ci.yml runs each step (tools/ci/hub-devices.sh <step>), and so does the local pre-push check (docs/ci.md).
. "$(dirname "$0")/lib.sh"

step_fmt() {
  cargo fmt -p hub-coord -p hub-devices -p hub-vecmap -- --check
}

step_clippy() {
  cargo clippy -p hub-coord -p hub-devices --all-targets -- -D warnings
}

# The backends' contract suite (feature testkit, their dev-dependency).
step_clippy_hub_coord_testkit() {
  cargo clippy -p hub-coord --all-targets --features testkit -- -D warnings
}

# Without the bank reader (feature bank, off in the images without bank slots),
# and without Green Power too (green-power, off in the images whose radio
# cannot do it).
step_clippy_hub_devices_nodefault() {
  cargo clippy -p hub-devices --no-default-features --features green-power --all-targets -- -D warnings
  cargo clippy -p hub-devices --no-default-features --all-targets -- -D warnings
}

# The images without PSRAM: device knowledge read from the records.
step_clippy_hub_devices_cold_data() {
  cargo clippy -p hub-devices --all-targets --features cold-data -- -D warnings
}

step_clippy_hub_vecmap() {
  cargo clippy -p hub-vecmap --all-targets --all-features -- -D warnings
}

# One JSON deserializer per type in the images, one json! member
# insert: tools/firmware-clippy.
step_firmware_json_reader() {
  CLIPPY_CONF_DIR=tools/firmware-clippy cargo clippy -p hub-app -p hub-devices -p hub-mqtt -p hub-ota --all-features --lib -- -A clippy::all -D clippy::disallowed_methods -D clippy::disallowed_macros
}

step_test_hub_vecmap() {
  cargo test -p hub-vecmap --all-features
}

step_test_hub_devices() {
  cargo test -p hub-devices
}

step_test_hub_devices_advanced() {
  cargo test -p hub-devices --features advanced
}

# Every scenario with each device's interview knowledge out of RAM
# whenever its record holds it (feature cold-data, the images without
# PSRAM; docs/no-psram.md "Cold device data"): the same answers,
# events and records.
step_test_hub_devices_cold_stress() {
  HUB_COLD_STRESS=1 cargo test -p hub-devices --features advanced,cold-data
}

# As zrh-gw03: without the Lumi vibration sensors and cubes, whose
# definitions are then refused (feature no-lumi-motion), and without
# the configuration check after unseen resets (no-config-recheck).
step_test_hub_devices_cold_data_no_lumi_motion() {
  cargo test -p hub-devices --features cold-data,no-lumi-motion,no-config-recheck --lib -- templates ias
}

# As zrh-gw03 is built (its cargo configuration): derived Debug shallow,
# std included (-Zbuild-std: `Option`'s Debug prints `Some` alone then). The
# configure's keys, the API's values and the messages the tests check stay
# as in every other build (RUSTC_BOOTSTRAP: the flags are unstable; the
# host target named: the flags reach no build script or proc macro, as in a
# cross build; a target dir of its own: the flags rebuild everything).
step_test_fmt_debug_shallow() {
  export RUSTC_BOOTSTRAP=1 RUSTFLAGS="-Zfmt-debug=shallow" CARGO_TARGET_DIR=target/fmt-debug-shallow
  local std
  std="-Zbuild-std --target $(rustc -vV | sed -n 's/^host: //p')"
  cargo test $std -p hub-devices --features cold-data,no-lumi-motion --lib
  cargo test $std -p hub-ezsp --lib
  cargo test $std -p hub-app --no-default-features --features ezsp,ota,cold-data,health-extras,no-lumi-motion --lib
}

# As zrh-gw03: without the alarm panel (feature no-ias-ace), its
# requests answer `unsupported`.
step_test_hub_app_no_ias_ace() {
  cargo test -p hub-app --no-default-features --features zrhp,no-ias-ace --lib alarm_requests
}

# ZRHP alone: no Zigbee device OTA, no remote radio, no JSON migration
# reader (as the lite edition and the 4 MB images: records of releases
# before 0.5.0 are kept unread; the no-default ZRHP runs above too),
# no health extras.
step_test_hub_app_nodefault_zrhp() {
  cargo test -p hub-app --no-default-features --features zrhp
}

# As the lite edition: with the knowledge read from the records (the
# no-PSRAM heap bound, the registry's cold tests), and the app's
# suite (its baseline goldens included) with it out of RAM, on
# zrh-lite's ZRHP link (hub-ncp minimal-link: a window of 4).
step_test_hub_app_lite() {
  cargo test -p hub-app --no-default-features --features zrhp,cold-data,hub-ncp/minimal-link
}

step_test_hub_app_cold_stress() {
  HUB_COLD_STRESS=1 cargo test -p hub-app --no-default-features --features zrhp,cold-data --lib
}

step_test_hub_web_nodefault() {
  cargo test -p hub-web --no-default-features
}

# The page's upload of a backup to restore: frames within the hub's limit.
# Skipped on a build machine without Node.js (the CI's has it).
step_web_upload() {
  [ -n "${CI:-}" ] || command -v node >/dev/null || { echo "no node: skipped"; return; }
  node crates/hub-web/tests/upload.mjs
}

# Every variant's page and modules compressed again within their
# budgets: the same for every feature selection, so once (the runs
# below check their own embedded build). Each variant's bytes printed
# (--nocapture; the pre-push check's summary reads them).
step_hub_web_budgets() {
  cargo test -p hub-web -- --ignored every_variant_fits_its_budgets --nocapture
}

# The 4 MB S3 image's page: streamed OTA (Updates tab), no health extras.
step_test_hub_web_ota() {
  cargo test -p hub-web --features ota
}

step_no_ota_links_no_hub_ota() {
  ! cargo tree -p hub-app --no-default-features -e normal | grep -q ' hub-ota v'
}

step_test_hub_web_advanced() {
  cargo test -p hub-web --features advanced
}

# The gateway's page (zrh-donglem): advanced, OTA store, gateway cards, the health extras, the problem reports.
step_test_hub_web_gateway() {
  cargo test -p hub-web --features advanced,ota-store,gateway,health-extras,report
}

# The lite edition's page (zrh-lite; zrh-gw03 with the IRAM heap's row too): streamed OTA, gateway cards, the TI
# radio's update, the health extras, no advanced console.
step_test_hub_web_lite() {
  cargo test -p hub-web --features ota,gateway,health-extras,ti-update,iram
}

# The developer edition's pages (devtools: the ZCL console module always served), S3 and Dongle-M.
step_test_hub_web_dev_s3() {
  cargo test -p hub-web --features dev,ota-store,report
}

step_test_hub_web_dev_gateway() {
  cargo test -p hub-web --features dev,ota-store,gateway,report
}

ci_main "$@"
