#!/usr/bin/env bash
# The CI job `s31hub` (.github/workflows/ci.yml): zrh-s31hub firmware (ESP32-S31, ESP-IDF v6.1.1, in-process zigbee-rs NCP; docs/esp32-s31.md).
# ci.yml runs each step (tools/ci/s31hub.sh <step>), and so does the local pre-push check (docs/ci.md).
. "$(dirname "$0")/lib.sh"

# Bindings with espup's libclang (~/.espup/esp-clang), not ESP-IDF's esp-clang: 1.7 GB less
# in CI's cache.
export ESP_IDF_INSTALL_CLANG=false

step_build() {
  cd firmware/s31hub
  ../../tools/ci-retry-download.sh cargo build --release
}

step_fmt_clippy() {
  cd firmware/s31hub
  cargo fmt --check
  cargo clippy --release -- -D warnings
  cargo clippy --release --no-default-features -- -D warnings
}

step_app_image() {
  mkdir -p target
  py=$(ls -d "$PWD"/firmware/s31hub/.embuild/espressif/python_env/*/bin/python | head -1)
  CHIP=esp32s31 TARGET_DIR=firmware/s31hub/target FLASH_SIZE=16MB MAX_APP_BYTES=6291456 ESPTOOL="$py -m esptool" \
    tools/make-app-image.sh release target/zrh-s31hub-app.bin zrh-s31hub
  EMBUILD=firmware/s31hub/.embuild tools/make-partition-table.sh firmware/s31hub/partitions.csv target/partitions-s31-16mb.bin 16MB
  # The ESP-IDF build's table is partitions.csv's (CONFIG_PARTITION_TABLE_CUSTOM), byte for byte.
  cmp target/partitions-s31-16mb.bin firmware/s31hub/target/riscv32imafc-esp-espidf/release/build/esp-idf-sys-*/out/build/partition_table/partition-table.bin
  size="$(find firmware/s31hub/.embuild/espressif/tools -name riscv32-esp-elf-size -type f | head -1)"
  "$size" -A firmware/s31hub/target/riscv32imafc-esp-espidf/release/zrh-s31hub | grep -E "^\.(iram0\.text|dram0\.(data|bss)|flash\.(text|rodata)|rtc_noinit|ext_ram\.bss) "
}

# The in-process NCP's memory placement in the linked image: the
# 802.15.4 driver callbacks in IRAM touching only internal data, their
# state in internal SRAM, the NCP's composed objects in PSRAM
# (zigbee-rs's tools/check-idf-radio-iram.sh checks the crate's object
# code; this the image).
step_placement() {
  tools="$(dirname "$(find firmware/s31hub/.embuild/espressif/tools -name riscv32-esp-elf-nm -type f | head -1)")"
  tools/check-s31-placement.py "$tools" firmware/s31hub/target/riscv32imafc-esp-espidf/release/zrh-s31hub | tee -a "$GITHUB_STEP_SUMMARY"
  # The modem reset at the start (firmware/components/modem_reset): ESP-IDF's call goes through it.
  "$tools/riscv32-esp-elf-objdump" -d --no-show-raw-insn firmware/s31hub/target/riscv32imafc-esp-espidf/release/zrh-s31hub \
    | grep -E "(jal|jalr|call|tail)[[:space:]].*<__wrap_esp_perip_clk_init>" >/dev/null \
    || { echo "::error::nothing calls __wrap_esp_perip_clk_init: the modem is not reset at the start"; exit 1; }
  # The S31's own Wi-Fi: its driver's timers armed through the guard (firmware/components/wifi_timer_guard).
  tools/check-wifi-timer-guard.py "$tools/riscv32-esp-elf-objdump" firmware/s31hub/target/riscv32imafc-esp-espidf/release/zrh-s31hub
}

ci_main "$@"
