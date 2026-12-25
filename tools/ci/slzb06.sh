#!/usr/bin/env bash
# The CI job `slzb06` (.github/workflows/ci.yml): zrh-slzb06 firmware (SMLIGHT SLZB-06, classic ESP32 without PSRAM; untested board profile).
# ci.yml runs each step (tools/ci/slzb06.sh <step>), and so does the local pre-push check (docs/ci.md).
. "$(dirname "$0")/lib.sh"

step_build() {
  (cd firmware/slzb06 && ../../tools/ci-retry-download.sh cargo build --release && ../../tools/save-sdkconfig.sh target zrh-slzb06 zrh-slzb06)
  ESP_TOOLCHAIN="$ESP_TOOLCHAIN" tools/check-iram-heap-image.sh slzb06
}

step_no_psram() {
  cfg="$(ls -t target/xtensa-esp32-espidf/release/build/esp-idf-sys-*/out/sdkconfig | head -1)"
  if grep -qx 'CONFIG_SPIRAM=y' "$cfg"; then echo "PSRAM support in the no-PSRAM image"; exit 1; fi
  # One core, no RTC memory among the DRAM (docs/iram-heap.md).
  python3 -c 'import importlib.util,sys; s=importlib.util.spec_from_file_location("r","tools/release-images.py"); m=importlib.util.module_from_spec(s); s.loader.exec_module(m); m.check_iram_heap_sdkconfig(set(open(sys.argv[1]).read().splitlines()))' "$cfg"
  # No built-in examples (hub-app examples): never loaded without PSRAM.
  if (cd firmware/slzb06 && cargo tree -e features -i hub-app) | grep -q 'hub-app feature "examples"'; then echo "examples in firmware/slzb06"; exit 1; fi
}

step_stacks() {
  tools/check-gateway-stacks.sh "$(find .embuild/espressif/tools -name xtensa-esp32-elf-objdump -type f | head -1)" target/xtensa-esp32-espidf/release/zrh-slzb06 no-psram
  tools/check-wifi-timer-guard.py "$(find .embuild/espressif/tools -name xtensa-esp32-elf-objdump -type f | head -1)" target/xtensa-esp32-espidf/release/zrh-slzb06
}

step_app_image() {
  need_esptool
  CHIP=esp32 FLASH_SIZE=16MB FLASH_FREQ=40m MAX_APP_BYTES=6291456 tools/make-app-image.sh release target/zrh-slzb06-app.bin zrh-slzb06
  # The self-update (firmware/end) takes images of the running family.
  esptool --chip esp32 image-info target/zrh-slzb06-app.bin | grep -q "App version: zrh-slzb06-"
  tools/make-partition-table.sh firmware/slzb06/partitions.csv target/partitions-slzb06.bin 16MB
  boot="$(ls -t target/xtensa-esp32-espidf/release/build/esp-idf-sys-*/out/build/bootloader/bootloader.bin | head -1)"
  cp "$boot" target/bootloader-slzb06.bin
  # Blank otadata: the bootloader starts ota_0.
  esptool --chip esp32 merge-bin -o target/zrh-slzb06-full.bin --flash-mode dio --flash-freq 40m --flash-size 16MB \
    0x1000 target/bootloader-slzb06.bin 0x8000 target/partitions-slzb06.bin 0x20000 target/zrh-slzb06-app.bin
}

step_size_record() {
  nm="$(find .embuild/espressif/tools -name xtensa-esp32-elf-nm -type f | head -1)"
  mkdir -p target/size
  PATH="$(dirname "$nm"):$PATH" NM=xtensa-esp32-elf-nm CPPFILT=xtensa-esp32-elf-c++filt \
    python3 tools/size-report.py --top 60 target/xtensa-esp32-espidf/release/zrh-slzb06 \
      --record target/size/zrh-slzb06.json --image zrh-slzb06 --app-bin target/zrh-slzb06-app.bin --slot 6291456
}

step_static_ram() {
  size="$(find .embuild/espressif/tools -name xtensa-esp32-elf-size -type f | head -1)"
  "$size" -A target/xtensa-esp32-espidf/release/zrh-slzb06 | grep -E "^\.(iram0\.text|dram0\.(data|bss)|flash\.(text|rodata)) "
}

# After the upload: this build replaces the ELF.
step_with_remote_radio() {
  (cd firmware/slzb06 && ../../tools/ci-retry-download.sh cargo build --release --features remote-radio)
  CHIP=esp32 FLASH_SIZE=16MB FLASH_FREQ=40m MAX_APP_BYTES=6291456 tools/make-app-image.sh release target/zrh-slzb06-radio.bin zrh-slzb06
  off=$(fsize target/zrh-slzb06-app.bin) on=$(fsize target/zrh-slzb06-radio.bin)
  echo "zrh-slzb06 image: $off bytes, $on with the remote radio (+$((on - off)) bytes)"
}

# Its stacks too: the remote radio's ZRHP driver builds its link by
# value (tools/zrhp-stacks.sh checks it at BUILT_LINK_STACK).
step_stacks_remote_radio() {
  tools/check-gateway-stacks.sh "$(find .embuild/espressif/tools -name xtensa-esp32-elf-objdump -type f | head -1)" target/xtensa-esp32-espidf/release/zrh-slzb06 no-psram
  tools/check-wifi-timer-guard.py "$(find .embuild/espressif/tools -name xtensa-esp32-elf-objdump -type f | head -1)" target/xtensa-esp32-espidf/release/zrh-slzb06
}

ci_main "$@"
