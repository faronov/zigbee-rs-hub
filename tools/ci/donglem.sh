#!/usr/bin/env bash
# The CI job `donglem` (.github/workflows/ci.yml): zrh-donglem firmware (SONOFF Dongle Max, classic ESP32, hub on EZSP).
# ci.yml runs each step (tools/ci/donglem.sh <step>), and so does the local pre-push check (docs/ci.md).
. "$(dirname "$0")/lib.sh"

step_s32c1i_flag() {
  default=$(rustc +"$ESP_TOOLCHAIN" --print cfg --target xtensa-esp32-espidf)
  flagged=$(rustc +"$ESP_TOOLCHAIN" --print cfg --target xtensa-esp32-espidf -C target-feature=-s32c1i 2>/dev/null)
  grep -qx 'target_feature="s32c1i"' <<<"$default"
  if grep -qx 'target_feature="s32c1i"' <<<"$flagged"; then echo "-s32c1i did not remove the feature"; exit 1; fi
  grep -q '"target-feature=-s32c1i"' firmware/donglem/.cargo/config.toml
}

step_build_devtools() {
  (cd firmware/donglem && ../../tools/ci-retry-download.sh cargo build --release --features dev)
  tools/save-sdkconfig.sh target zrh-donglem zrh-donglem-devtools
  mkdir -p target-devtools/xtensa-esp32-espidf/release
  cp target/xtensa-esp32-espidf/release/zrh-donglem target-devtools/xtensa-esp32-espidf/release/
}

# Each ELF right after its build (the next build replaces it).
step_s32c1i_devtools() {
  tools/check-s32c1i.sh "$(find .embuild/espressif/tools -name xtensa-esp32-elf-objdump -type f | head -1)" target/xtensa-esp32-espidf/release/zrh-donglem
}

# 0.5.0 overflowed the main task's 8 KiB starting the hub on EZSP.
step_stacks_devtools() {
  tools/check-gateway-stacks.sh "$(find .embuild/espressif/tools -name xtensa-esp32-elf-objdump -type f | head -1)" target/xtensa-esp32-espidf/release/zrh-donglem psram
  tools/check-wifi-timer-guard.py "$(find .embuild/espressif/tools -name xtensa-esp32-elf-objdump -type f | head -1)" target/xtensa-esp32-espidf/release/zrh-donglem
}

step_build() {
  cd firmware/donglem
  ../../tools/ci-retry-download.sh cargo build --release
  ../../tools/save-sdkconfig.sh target zrh-donglem zrh-donglem
}

step_s32c1i() {
  tools/check-s32c1i.sh "$(find .embuild/espressif/tools -name xtensa-esp32-elf-objdump -type f | head -1)" target/xtensa-esp32-espidf/release/zrh-donglem
}

step_stacks() {
  tools/check-gateway-stacks.sh "$(find .embuild/espressif/tools -name xtensa-esp32-elf-objdump -type f | head -1)" target/xtensa-esp32-espidf/release/zrh-donglem psram
  tools/check-wifi-timer-guard.py "$(find .embuild/espressif/tools -name xtensa-esp32-elf-objdump -type f | head -1)" target/xtensa-esp32-espidf/release/zrh-donglem
}

step_s32c1i_positive_control() {
  cargo +"$ESP_TOOLCHAIN" rustc -q --release -Zbuild-std=core --target xtensa-esp32-none-elf --manifest-path tools/s32c1i-control/Cargo.toml --target-dir target/s32c1i-control -- --emit=obj -Zfunction-sections=no
  od="$(find .embuild/espressif/tools -name xtensa-esp32-elf-objdump -type f | head -1)"
  out=$(tools/check-s32c1i.sh "$od" target/s32c1i-control/xtensa-esp32-none-elf/release/deps/s32c1i_control-*.o) && rc=0 || rc=$?
  echo "$out"
  # Fails, and finds every one of the control's six atomics.
  test "$rc" -eq 1
  test "$(grep -c '^S32C1I compare-and-set in Rust' <<<"$out")" -eq 6
}

step_rng_entropy() {
  nm="$(find .embuild/espressif/tools -name xtensa-esp32-elf-nm -type f | head -1)"
  syms=$("$nm" target/xtensa-esp32-espidf/release/zrh-donglem)
  grep -q " T bootloader_random_enable$" <<<"$syms"
  grep -q " T bootloader_random_disable$" <<<"$syms"
}

step_app_image() {
  need_esptool
  CHIP=esp32 FLASH_SIZE=16MB FLASH_FREQ=40m MIN_REV_FULL=300 MAX_APP_BYTES=6291456 tools/make-app-image.sh release target/zrh-donglem-app.bin zrh-donglem
  # The self-update (firmware/end) selects zrh-donglem images only.
  esptool --chip esp32 image-info target/zrh-donglem-app.bin | grep -q "App version: zrh-donglem-"
  # The built-in examples: loaded with its PSRAM (hub-app examples).
  (cd firmware/donglem && cargo tree -e features -i hub-app) | grep -q 'hub-app feature "examples"'
}

step_size_record() {
  nm="$(find .embuild/espressif/tools -name xtensa-esp32-elf-nm -type f | head -1)"
  mkdir -p target/size
  PATH="$(dirname "$nm"):$PATH" NM=xtensa-esp32-elf-nm CPPFILT=xtensa-esp32-elf-c++filt \
    python3 tools/size-report.py --top 60 target/xtensa-esp32-espidf/release/zrh-donglem \
      --record target/size/zrh-donglem.json --image zrh-donglem --app-bin target/zrh-donglem-app.bin --slot 6291456
}

step_partition_table() {
  tools/make-partition-table.sh firmware/donglem/partitions.csv target/partitions-donglem.bin 16MB
  echo "639d27a0418b260e0242fa6d4c93514bf5273c2ffd22f6229066ebac21f3ca66  target/partitions-donglem.bin" | sha256_check
  python3 tools/make-otadata.py --seq 2 -o target/otadata-donglem-ota1.bin
}

step_release_images() {
  version=$(sed -n 's/^version = "\(.*\)"$/\1/p' firmware/hub/Cargo.toml | head -1)
  # A fresh output directory: release-images.py reuses an updater image it finds there (a local lane keeps target/).
  rm -rf target/release-dryrun
  python3 tools/release-images.py --version "$version" --tag "hub-v$version" --commit "$GITHUB_SHA" --boards donglem --out target/release-dryrun
  # The manifest against its committed snapshot (stamps normalized; RFC 0001): an unintended change fails here.
  python3 tools/manifest-golden.py --check target/release-dryrun/release-manifest-full.json tools/golden/release-manifest-donglem.json
}

step_static_ram() {
  size="$(find .embuild/espressif/tools -name xtensa-esp32-elf-size -type f | head -1)"
  "$size" -A target/xtensa-esp32-espidf/release/zrh-donglem | grep -E "^\.(iram0\.text|dram0\.(data|bss)|flash\.(text|rodata)) "
}

# After the upload: this build replaces the ELF.
step_with_znp() {
  size="$(find .embuild/espressif/tools -name xtensa-esp32-elf-size -type f | head -1)"
  before=$("$size" -A target/xtensa-esp32-espidf/release/zrh-donglem | awk '/^\.flash\.(text|rodata) /{s+=$2} END{print s}')
  (cd firmware/donglem && ../../tools/ci-retry-download.sh cargo build --release --features znp)
  after=$("$size" -A target/xtensa-esp32-espidf/release/zrh-donglem | awk '/^\.flash\.(text|rodata) /{s+=$2} END{print s}')
  echo "flash text+rodata: $before without znp, $after with (+$((after - before)) bytes)"
}

step_without_remote_radio() {
  (cd firmware/donglem && ../../tools/ci-retry-download.sh cargo build --release --no-default-features)
  CHIP=esp32 FLASH_SIZE=16MB FLASH_FREQ=40m MIN_REV_FULL=300 MAX_APP_BYTES=6291456 tools/make-app-image.sh release target/zrh-donglem-lite.bin zrh-donglem
  on=$(fsize target/zrh-donglem-app.bin) off=$(fsize target/zrh-donglem-lite.bin)
  echo "zrh-donglem image: $on bytes, $off without the remote radio (+$((on - off)) bytes)"
}

ci_main "$@"
