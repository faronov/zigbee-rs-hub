#!/usr/bin/env bash
# The CI job `docs` (.github/workflows/ci.yml): Documentation, API schema, board registry, Python tools and source rules.
# ci.yml runs each step (tools/ci/docs.sh <step>), and so does the local pre-push check (docs/ci.md).
. "$(dirname "$0")/lib.sh"

step_i18n_check_tests() {
  python3 -m unittest tools/test_docs_i18n_check.py
}

# Errors fail (a missing pair, header lines, broken links); a stale
# translation is a warning annotation (docs/TRANSLATING.md).
step_i18n_check() {
  python3 tools/docs_i18n_check.py
}

# Changelog fragments (changelog.d/, CONTRIBUTING.md): each one's format;
# CHANGELOG.md itself only changes in a release pull request.
step_changelog() {
  python3 -m unittest tools/test_changelog.py
  python3 tools/changelog.py check
}

# The board registry (boards/, tools/boardc, RFC 0001): the compiler's
# tests, the registry valid (errors fail, warnings are listed), its
# JSON Schemas and hub-core's profile constants the generated ones.
step_board_registry() {
  cargo test -p hub-boardc
  cargo fmt -p hub-boardc -- --check
  cargo clippy -p hub-boardc --all-targets -- -D warnings
  cargo run -q --bin boardc -- validate
  cargo run -q --bin boardc -- schema --check
  cargo run -q --bin boardc -- gen --check
}

step_s3_flashing_helpers() {
  python3 -m unittest discover -s tools/flow -p 'test_*.py'
}

# The signing round trips (tools/test_sign_manifest.py) must run here, never be skipped.
# One test file per line: parallel pull requests that add one merge without conflicts.
step_python_tools() {
  export ZRH_REQUIRE_ED25519="1"
  tests=(
    tools/test_check_iram_fn.py
    tools/test_check_s31_placement.py
    tools/test_ci_changes.py
    tools/test_ci_retry_download.py
    tools/test_ci_retry_registry.py
    tools/test_firmware_artifact_diff.py
    tools/test_hub_build.py
    tools/test_iram_heap.py
    tools/test_make_otadata.py
    tools/test_manifest_golden.py
    tools/test_precheck.py
    tools/test_release_images.py
    tools/test_release_inputs.py
    tools/test_release_notes.py
    tools/test_short_calls.py
    tools/test_sign_manifest.py
    tools/test_size_report.py
    tools/test_stack_check.py
    tools/test_thread_exit.py
    tools/test_wifi_timer_guard.py
    tools/test_xtensa_install.py
    tools/test_zigbee_rs_pin.py
  )
  python3 -m unittest "${tests[@]}"
}

step_passport() {
  python3 -m unittest tools/test_passport.py
}

# The schema's inventory and recorded session are compared by hub-app's
# tests in the host job (tests_api_schema, with hubctl's features).
step_api_schema() {
  python3 -m unittest tools/test_api_schema.py
  python3 tools/api_schema.py check
}

step_setup_ap_dns() {
  ! grep -rn 'EspWifi::new(' firmware/gateway firmware/hub firmware/espapp --include=*.rs
}

# One JSON deserializer per type in the images (tools/firmware-clippy,
# hub-devices' job): the ESP-only crates (no host build, no tests) by their text.
step_esp_json_reader() {
  if grep -rnE 'serde_json::(\{[^}]*)?\b(from_str|from_reader)\b' firmware/espapp/src firmware/hub/src firmware/gateway/src firmware/donglem/src firmware/slzb06/src; then exit 1; fi
}

step_esp_json_builder() {
  if grep -rnE 'serde_json::(\{[^}]*)?\bjson\b' firmware/espapp/src firmware/hub/src firmware/gateway/src firmware/donglem/src firmware/slzb06/src; then exit 1; fi
}

ci_main "$@"
