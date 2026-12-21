#!/usr/bin/env bash
# The CI job `teth` (.github/workflows/ci.yml): zrh-teth and its updater (the lite edition's ZNP image with PSRAM support on the 16 MB safeboot table; LilyGO T-ETH-Lite ESP32, untested board profile, not released).
# ci.yml runs each step (tools/ci/teth.sh <step>), and so does the local pre-push check (docs/ci.md).
. "$(dirname "$0")/lib.sh"

# zrh-gw90's features with PSRAM support: its Rust heap goes to PSRAM, so its Rust atomics
# must not use S32C1I (as zrh-zbbp's).
step_s32c1i_flag() {
  grep -q '"target-feature=-s32c1i"' firmware/teth/.cargo/config.toml
}

step_build() {
  cd firmware/teth
  ../../tools/ci-retry-download.sh cargo build --release
  ../../tools/save-sdkconfig.sh target zrh-teth zrh-teth
}

# firmware/safeboot for xtensa-esp32-espidf with the feature board-teth: the RTL8201 with the T-ETH-Lite's
# pins, zrh-teth- images for 16 MB only, kept in target-safeboot-teth/.
step_build_updater() {
  tools/ci-retry-download.sh tools/build-hub-firmware.sh --layout safeboot-teth
}

step_s32c1i() {
  tools/check-s32c1i.sh "$(find .embuild/espressif/tools -name xtensa-esp32-elf-objdump -type f | head -1)" target/xtensa-esp32-espidf/release/zrh-teth
}

step_stacks() {
  tools/check-gateway-stacks.sh "$(find .embuild/espressif/tools -name xtensa-esp32-elf-objdump -type f | head -1)" target/xtensa-esp32-espidf/release/zrh-teth psram
  tools/check-wifi-timer-guard.py "$(find .embuild/espressif/tools -name xtensa-esp32-elf-objdump -type f | head -1)" target/xtensa-esp32-espidf/release/zrh-teth target-safeboot-teth/xtensa-esp32-espidf/release/zrh-safeboot
}

# PSRAM support (the WROVER-E's, ESP-IDF's pins), chip revision 3, no TLS, 16 MB, a bootloader with app
# rollback; no EZSP, MQTT, remote radio or ZRHP host; the ZNP backend, the full catalog's bank code, the
# OTA image store and the built-in examples linked; the RTL8201's driver linked; the app image (DIO 40 MHz,
# 16 MB, chip v3.0+) within the 6 MiB app slot and the updater within its 1 984 KiB factory slot.
step_check_size() {
  need_esptool
  cfg="$(ls -t target/xtensa-esp32-espidf/release/build/esp-idf-sys-*/out/sdkconfig | head -1)"
  for want in CONFIG_SPIRAM=y CONFIG_SPIRAM_SPEED_40M=y CONFIG_ESP32_REV_MIN_3=y CONFIG_ESPTOOLPY_FLASHSIZE_16MB=y \
      CONFIG_ESPTOOLPY_FLASHMODE_DIO=y CONFIG_ESPTOOLPY_FLASHFREQ_40M=y CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE=y \
      CONFIG_MBEDTLS_TLS_DISABLED=y CONFIG_ETH_USE_ESP32_EMAC=y CONFIG_D0WD_PSRAM_CS_IO=16 CONFIG_D0WD_PSRAM_CLK_IO=17 \
      'CONFIG_APP_PROJECT_VER="zrh-teth-'; do
    grep -q "^$want" "$cfg" || { echo "zrh-teth's sdkconfig has no $want"; exit 1; }
  done
  for f in json-migration; do
    if (cd firmware/teth && cargo tree -e features -i hub-app) | grep -q "hub-app feature \"$f\""; then
      echo "$f in firmware/teth"; exit 1
    fi
  done
  (cd firmware/teth && cargo tree -e features -i hub-app) | grep -q 'hub-app feature "examples"'
  nm="$(find .embuild/espressif/tools -name xtensa-esp32-elf-nm -type f | head -1)"
  tools="$(dirname "$nm")"
  elf=target/xtensa-esp32-espidf/release/zrh-teth
  syms=$("$nm" -C "$elf")
  for s in mbedtls_ssl_handshake esp_mqtt_client_init 'hub_ezsp::' 'hub_mqtt::' 'hub_link::' 'hub_ncp::' 'zigbee_zrhp::'; do
    if grep -q "$s" <<<"$syms"; then echo "$s linked into zrh-teth"; exit 1; fi
  done
  for s in 'hub_znp::' 'CatalogStore::activate' 'WebInstall::begin' 'hub_ota::store::ImageStore' esp_psram_init esp_eth_phy_new_rtl8201; do
    grep -q "$s" <<<"$syms" || { echo "zrh-teth has no $s"; exit 1; }
  done
  grep -q esp_eth_phy_new_rtl8201 <<<"$("$nm" -C target-safeboot-teth/xtensa-esp32-espidf/release/zrh-safeboot)" \
    || { echo "its updater has no esp_eth_phy_new_rtl8201"; exit 1; }
  tools/make-partition-table.sh firmware/gw90/partitions.csv target/partitions-teth.bin 16MB
  CHIP=esp32 FLASH_SIZE=16MB FLASH_FREQ=40m MIN_REV_FULL=300 MAX_APP_BYTES=6291456 tools/make-app-image.sh release target/zrh-teth-app.bin zrh-teth
  esptool --chip esp32 image-info target/zrh-teth-app.bin | grep -q "App version: zrh-teth-[0-9]"
  TARGET_DIR=target-safeboot-teth CHIP=esp32 FLASH_SIZE=16MB FLASH_FREQ=40m MAX_APP_BYTES=2031616 tools/make-app-image.sh release target/zrh-safeboot-teth.bin zrh-safeboot
  tools/check-safeboot-ram.sh target-safeboot-teth/xtensa-esp32-espidf/release/zrh-safeboot zrh-safeboot-teth
  mkdir -p target/size
  PATH="$tools:$PATH" NM=xtensa-esp32-elf-nm CPPFILT=xtensa-esp32-elf-c++filt \
    python3 tools/size-report.py --top 60 "$elf" \
      --record target/size/zrh-teth.json --image zrh-teth --app-bin target/zrh-teth-app.bin --slot 6291456 > target/zrh-teth-size.txt
  "$tools/xtensa-esp32-elf-size" -A "$elf" > target/zrh-teth-sections.txt
  cp "$elf" target/zrh-teth.elf
  sec() { awk -v s="$1" '$1==s {print $2}' target/zrh-teth-sections.txt; }
  app=$(fsize target/zrh-teth-app.bin) sb=$(fsize target/zrh-safeboot-teth.bin)
  {
    echo "### zrh-teth (LilyGO T-ETH-Lite ESP32, not released)"
    echo
    echo "| Bytes | zrh-teth |"
    echo "|---|---:|"
    echo "| App image | $app |"
    echo "| Left in the 6 MiB slot | $((6291456 - app)) |"
    echo "| Static internal DRAM (.dram0.data + .bss) | $(( $(sec .dram0.data) + $(sec .dram0.bss) )) |"
    echo "| IRAM (.iram0.text) | $(sec .iram0.text) |"
    echo "| Its updater (zrh-safeboot, board-teth) | $sb ($((2031616 - sb)) left in 1 984 KiB) |"
  } | tee -a "$GITHUB_STEP_SUMMARY"
  echo "== zrh-teth: size by owner (top 60)"; cat target/zrh-teth-size.txt
  grep -E "^\.(iram0\.text|dram0\.(data|bss)|flash\.(text|rodata)) " target/zrh-teth-sections.txt
}

# The full flash image for a first install over UART0 (docs/lilygo-t-eth.md): its own bootloader, the
# 16 MB table, the otadata that selects ota_0 (seq 1; without it the bootloader starts the updater), the
# updater, the app; padded to 16 MB.
step_full_image() {
  boot="$(ls -t target/xtensa-esp32-espidf/release/build/esp-idf-sys-*/out/build/bootloader/bootloader.bin | head -1)"
  cp "$boot" target/bootloader-teth.bin
  # 16 MB in its header (byte 3's high nibble: 4).
  python3 -c 'import sys; h=open(sys.argv[1],"rb").read(4); sys.exit(not (h[0] == 0xE9 and h[3] >> 4 == 4))' target/bootloader-teth.bin
  python3 tools/make-otadata.py --seq 1 --ota-slots 1 -o target/otadata-teth.bin
  esptool --chip esp32 merge-bin -o target/zrh-teth-full.bin --flash-mode dio --flash-freq 40m --flash-size 16MB --pad-to-size 16MB \
    0x1000 target/bootloader-teth.bin 0x8000 target/partitions-teth.bin 0xE000 target/otadata-teth.bin \
    0x10000 target/zrh-safeboot-teth.bin 0x200000 target/zrh-teth-app.bin
  test "$(fsize target/zrh-teth-full.bin)" = 16777216
  ls -l target/zrh-teth-full.bin target/zrh-teth-app.bin target/zrh-safeboot-teth.bin target/bootloader-teth.bin target/partitions-teth.bin
}

ci_main "$@"
