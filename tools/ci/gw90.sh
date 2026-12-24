#!/usr/bin/env bash
# The CI job `gw90` (.github/workflows/ci.yml): zrh-gw90 and its updater (the lite edition's ZNP image on the 16 MB safeboot table, classic ESP32 without PSRAM; AVATTO GW90-TI, field-tested board profile).
# ci.yml runs each step (tools/ci/gw90.sh <step>), and so does the local pre-push check (docs/ci.md).
. "$(dirname "$0")/lib.sh"

# No PSRAM (its in-package PSRAM's chip select GPIO16 is the radio's reset): every atomic is in internal
# RAM, where S32C1I is atomic, and ESP-IDF without PSRAM has no __atomic_* functions (as zrh-lite-znp).
step_s32c1i_flag() {
  if grep -q 'target-feature=-s32c1i' firmware/gw90/.cargo/config.toml; then echo "-s32c1i needs PSRAM's __atomic_* functions"; exit 1; fi
}

step_build() {
  cd firmware/gw90
  ../../tools/ci-retry-download.sh cargo build --release
  ../../tools/save-sdkconfig.sh target zrh-gw90 zrh-gw90
}

# firmware/safeboot for xtensa-esp32-espidf with the feature board-gw90: LAN8720 with the GW90-TI's pins,
# zrh-gw90- images for 16 MB only, kept in target-safeboot-gw90/ (release-images.py reads it there).
step_build_updater() {
  tools/ci-retry-download.sh tools/build-hub-firmware.sh --layout safeboot-gw90
}

step_stacks() {
  tools/check-gateway-stacks.sh "$(find .embuild/espressif/tools -name xtensa-esp32-elf-objdump -type f | head -1)" target/xtensa-esp32-espidf/release/zrh-gw90 lite
  tools/check-wifi-timer-guard.py "$(find .embuild/espressif/tools -name xtensa-esp32-elf-objdump -type f | head -1)" target/xtensa-esp32-espidf/release/zrh-gw90 target-safeboot-gw90/xtensa-esp32-espidf/release/zrh-safeboot
}

# The radio reset's falling edge on GPIO16 (the D0WDR2-V3's in-package PSRAM's chip select) is written
# inside ESP-IDF's flash guard, caches off: that code must be in IRAM, call nothing directly and load no
# constant (l32r).
step_radio_reset_iram() {
  tools/check-iram-fn.py "$(find .embuild/espressif/tools -name xtensa-esp32-elf-objdump -type f | head -1)" target/xtensa-esp32-espidf/release/zrh-gw90 'zrh_gateway::lines::write_with_flash_idle'
}

# No PSRAM, no TLS, 16 MB, a bootloader with app rollback, the setup access point; no EZSP, MQTT, remote
# radio, ZRHP host or JSON migration reader; the full catalog's bank code and the OTA image store linked;
# the app image (DIO 40 MHz, 16 MB) within the 6 MiB app slot and the updater within its 1 984 KiB factory
# slot (size gates); the partition table; size by owner.
step_check_size() {
  need_esptool
  cfg="$(ls -t target/xtensa-esp32-espidf/release/build/esp-idf-sys-*/out/sdkconfig | head -1)"
  python3 -c 'import importlib.util,sys; s=importlib.util.spec_from_file_location("r","tools/release-images.py"); m=importlib.util.module_from_spec(s); s.loader.exec_module(m); m.check_gw90_sdkconfig(open(sys.argv[1]).read())' "$cfg"
  for f in json-migration examples; do
    if (cd firmware/gw90 && cargo tree -e features -i hub-app) | grep -q "hub-app feature \"$f\""; then
      echo "$f in firmware/gw90"; exit 1
    fi
  done
  nm="$(find .embuild/espressif/tools -name xtensa-esp32-elf-nm -type f | head -1)"
  tools="$(dirname "$nm")"
  elf=target/xtensa-esp32-espidf/release/zrh-gw90
  syms=$("$nm" -C "$elf")
  for s in mbedtls_ssl_handshake _dtoa_r _strtod_l esp_mqtt_client_init esp_psram_init 'hub_ezsp::' 'hub_mqtt::' 'hub_link::' 'hub_ncp::' 'zigbee_zrhp::'; do
    if grep -q "$s" <<<"$syms"; then echo "$s linked into zrh-gw90"; exit 1; fi
  done
  for s in 'hub_znp::' 'CatalogStore::activate' 'WebInstall::begin' 'hub_ota::store::ImageStore'; do
    grep -q "$s" <<<"$syms" || { echo "zrh-gw90 has no $s"; exit 1; }
  done
  tools/make-partition-table.sh firmware/gw90/partitions.csv target/partitions-gw90.bin 16MB
  CHIP=esp32 FLASH_SIZE=16MB FLASH_FREQ=40m MAX_APP_BYTES=6291456 tools/make-app-image.sh release target/zrh-gw90-app.bin zrh-gw90
  esptool --chip esp32 image-info target/zrh-gw90-app.bin | grep -q "App version: zrh-gw90-[0-9]"
  TARGET_DIR=target-safeboot-gw90 CHIP=esp32 FLASH_SIZE=16MB FLASH_FREQ=40m MAX_APP_BYTES=2031616 tools/make-app-image.sh release target/zrh-safeboot-gw90.bin zrh-safeboot
  tools/check-safeboot-ram.sh target-safeboot-gw90/xtensa-esp32-espidf/release/zrh-safeboot zrh-safeboot-gw90
  mkdir -p target/size
  PATH="$tools:$PATH" NM=xtensa-esp32-elf-nm CPPFILT=xtensa-esp32-elf-c++filt \
    python3 tools/size-report.py --top 60 "$elf" \
      --record target/size/zrh-gw90.json --image zrh-gw90 --app-bin target/zrh-gw90-app.bin --slot 6291456 > target/zrh-gw90-size.txt
  "$tools/xtensa-esp32-elf-size" -A "$elf" > target/zrh-gw90-sections.txt
  cp "$elf" target/zrh-gw90.elf
  sec() { awk -v s="$1" '$1==s {print $2}' target/zrh-gw90-sections.txt; }
  app=$(fsize target/zrh-gw90-app.bin) sb=$(fsize target/zrh-safeboot-gw90.bin)
  {
    echo "### zrh-gw90 (AVATTO GW90-TI)"
    echo
    echo "| Bytes | zrh-gw90 |"
    echo "|---|---:|"
    echo "| App image | $app |"
    echo "| Left in the 6 MiB slot | $((6291456 - app)) |"
    echo "| Static internal DRAM (.dram0.data + .bss) | $(( $(sec .dram0.data) + $(sec .dram0.bss) )) |"
    echo "| IRAM (.iram0.text) | $(sec .iram0.text) |"
    echo "| Its updater (zrh-safeboot, board-gw90) | $sb ($((2031616 - sb)) left in 1 984 KiB) |"
  } | tee -a "$GITHUB_STEP_SUMMARY"
  echo "== zrh-gw90: size by owner (top 60)"; cat target/zrh-gw90-size.txt
  grep -E "^\.(iram0\.text|dram0\.(data|bss)|flash\.(text|rodata)) " target/zrh-gw90-sections.txt
}

# hub-release.yml's assembly: the full flash image (its own bootloader, the 16 MB table, otadata, its
# updater, the app; padded to 16 MB), the parts, its manifest entry (the web flasher's erase-only install).
step_release_images() {
  version=$(sed -n 's/^version = "\(.*\)"$/\1/p' firmware/hub/Cargo.toml | head -1)
  # The registry's target dir (target-gw90/, boards/images): this job builds into target/.
  rm -rf target-gw90 && ln -s target target-gw90
  # A fresh output directory: release-images.py reuses an updater image it finds there (a local lane keeps target/).
  rm -rf target/release-dryrun-gw90
  python3 tools/release-images.py --version "$version" --tag "hub-v$version" --commit "$GITHUB_SHA" --boards gw90 --out target/release-dryrun-gw90
  # The manifest against its committed snapshot (stamps normalized; RFC 0001): an unintended change fails here.
  python3 tools/manifest-golden.py --check target/release-dryrun-gw90/release-manifest-full.json tools/golden/release-manifest-gw90.json
  ls -l target/release-dryrun-gw90
  jq -e '.boards[0] | .id == "avatto-gw90" and .web_install == true and .usb_erase == true and .flash == ["full"] and .files.full.size == 16777216 and .layout == "safeboot-16mb"' target/release-dryrun-gw90/release-manifest-full.json
}

ci_main "$@"
