#!/usr/bin/env bash
# The CI job `mp10` (.github/workflows/ci.yml): zrh-mp10 and its updater (the gateway firmware on ZNP for the SONOFF Dongle-MP10's ESP32-S3, 16 MB + 8 MB octal PSRAM, CH390 Ethernet; untested board profile).
# ci.yml runs each step (tools/ci/mp10.sh <step>), and so does the local pre-push check (docs/ci.md).
. "$(dirname "$0")/lib.sh"

# Its Rust heap is in PSRAM: Rust atomics must not use S32C1I (as tbr-hub's).
step_s32c1i_flag() {
  grep -q '"target-feature=-s32c1i"' firmware/mp10/.cargo/config.toml
}

step_build() {
  cd firmware/mp10
  ../../tools/ci-retry-download.sh cargo build --release
  ../../tools/save-sdkconfig.sh target zrh-mp10 zrh-mp10
}

# firmware/safeboot for the S3 with the feature board-mp10 (zrh-mp10- images for 16 MB, the hub's settings in
# the gateway's namespace, the CH390 from firmware/ch390), in target-safeboot-mp10/ (release-images.py reads it).
step_build_updater() {
  tools/ci-retry-download.sh tools/build-hub-firmware.sh --layout safeboot-mp10
}

step_s32c1i() {
  tools/check-s32c1i.sh "$(find .embuild/espressif/tools -name xtensa-esp32s3-elf-objdump -type f | head -1)" target/xtensa-esp32s3-espidf/release/zrh-mp10
}

# The PSRAM profile (its app runs only with PSRAM); the ZNP worker's stack.
step_stacks() {
  tools/check-gateway-stacks.sh "$(find .embuild/espressif/tools -name xtensa-esp32s3-elf-objdump -type f | head -1)" target/xtensa-esp32s3-espidf/release/zrh-mp10 psram
  tools/check-wifi-timer-guard.py "$(find .embuild/espressif/tools -name xtensa-esp32s3-elf-objdump -type f | head -1)" target/xtensa-esp32s3-espidf/release/zrh-mp10 target-safeboot-mp10/xtensa-esp32s3-espidf/release/zrh-safeboot
}

# Its settings (octal PSRAM, 16 MB, a bootloader with app rollback, the console on USB-Serial-JTAG, SPI
# Ethernet); the ZNP backend alone with the TI ROM loader's streamed flasher and the CH390 driver (no ZRHP host
# core, no EZSP, no MG24 tools or files region, no remote radio), MQTT, the full catalog with its TLS download,
# the Zigbee OTA image store; the updater with the CH390; the app image (DIO 80 MHz, 16 MB) within the 6 MiB
# app slot with at least 64 KiB left, the updater within its 1 984 KiB factory slot (size gates); size by owner.
step_check_size() {
  need_esptool
  cfg="$(ls -t target/xtensa-esp32s3-espidf/release/build/esp-idf-sys-*/out/sdkconfig | head -1)"
  grep -q 'CONFIG_APP_PROJECT_VER="zrh-mp10-' "$cfg"
  python3 -c 'import importlib.util,sys; s=importlib.util.spec_from_file_location("r","tools/release-images.py"); m=importlib.util.module_from_spec(s); s.loader.exec_module(m); m.check_mp10_sdkconfig(open(sys.argv[1]).read())' "$cfg"
  sbcfg="$(ls -t target-safeboot-mp10/xtensa-esp32s3-espidf/release/build/esp-idf-sys-*/out/sdkconfig | head -1)"
  grep -qx 'CONFIG_ESP_CONSOLE_USB_SERIAL_JTAG=y' "$sbcfg"
  (cd firmware/mp10 && cargo tree -e features -i hub-app) | grep -q 'hub-app feature "examples"'
  if (cd firmware/mp10 && cargo tree -e features -i hub-app) | grep -q 'hub-app feature "json-migration"'; then
    echo "json-migration in firmware/mp10"; exit 1
  fi
  nm="$(find .embuild/espressif/tools -name xtensa-esp32s3-elf-nm -type f | head -1)"
  tools="$(dirname "$nm")"
  elf=target/xtensa-esp32s3-espidf/release/zrh-mp10
  syms=$("$nm" -C "$elf")
  for s in esp_core_dump_write 'hub_link::' 'hub_ncp::' 'zigbee_zrhp::' 'hub_ezsp::' 'zrh_gateway::ncp::' \
           'zrh_gateway::files::' 'zrh_gateway::geckoflash::'; do
    if grep -q "$s" <<<"$syms"; then echo "$s linked into zrh-mp10"; exit 1; fi
  done
  # The ZNP backend, the TI ROM loader's flasher, the CH390 driver (with the PHY's polarity recovery), the
  # console on USB-Serial-JTAG, MQTT, the full catalog's bank code and TLS download, the OTA image store,
  # the hubdata store, PSRAM.
  for s in 'hub_znp::' 'zrh_gateway::tiflash::' 'zrh_gateway::bsl::' esp_eth_mac_new_ch390 esp_eth_phy_new_ch390 \
           ch390_phy_check_pn usb_serial_jtag_read_bytes 'hub_mqtt::' 'CatalogStore::activate' mbedtls_ssl_handshake \
           'hub_ota::store::ImageStore' 'zrh_gateway::hubdata::ram_only_reason' esp_psram_init; do
    grep -q "$s" <<<"$syms" || { echo "zrh-mp10 has no $s"; exit 1; }
  done
  sbelf=target-safeboot-mp10/xtensa-esp32s3-espidf/release/zrh-safeboot
  sbsyms=$("$nm" -C "$sbelf")
  grep -q esp_eth_mac_new_ch390 <<<"$sbsyms" || { echo "its updater has no CH390 driver"; exit 1; }
  tools/make-partition-table.sh firmware/hub/partitions-16mb.csv target/partitions-mp10.bin 16MB
  FLASH_SIZE=16MB MAX_APP_BYTES=6291456 tools/make-app-image.sh release target/zrh-mp10-app.bin zrh-mp10
  esptool --chip esp32s3 image-info target/zrh-mp10-app.bin | grep -q "App version: zrh-mp10-[0-9]"
  app=$(fsize target/zrh-mp10-app.bin)
  if [ $((6291456 - app)) -lt 65536 ]; then echo "zrh-mp10: $app B leaves less than 64 KiB of the 6 MiB slot"; exit 1; fi
  TARGET_DIR=target-safeboot-mp10 FLASH_SIZE=16MB MAX_APP_BYTES=2031616 tools/make-app-image.sh release target/zrh-safeboot-mp10.bin zrh-safeboot
  mkdir -p target/size
  PATH="$tools:$PATH" NM=xtensa-esp32s3-elf-nm CPPFILT=xtensa-esp32s3-elf-c++filt \
    python3 tools/size-report.py --top 60 "$elf" \
      --record target/size/zrh-mp10.json --image zrh-mp10 --app-bin target/zrh-mp10-app.bin --slot 6291456 --reserve 65536 > target/zrh-mp10-size.txt
  "$tools/xtensa-esp32s3-elf-size" -A "$elf" > target/zrh-mp10-sections.txt
  cp "$elf" target/zrh-mp10.elf
  sec() { awk -v s="$1" '$1==s {print $2}' target/zrh-mp10-sections.txt; }
  sb=$(fsize target/zrh-safeboot-mp10.bin)
  {
    echo "### zrh-mp10 (SONOFF Dongle-MP10)"
    echo
    echo "| Bytes | zrh-mp10 |"
    echo "|---|---:|"
    echo "| App image | $app |"
    echo "| Left in the 6 MiB slot | $((6291456 - app)) |"
    echo "| Static internal DRAM (.dram0.data + .bss) | $(( $(sec .dram0.data) + $(sec .dram0.bss) )) |"
    echo "| IRAM (.iram0.text) | $(sec .iram0.text) |"
    echo "| Its updater (zrh-safeboot, board-mp10) | $sb ($((2031616 - sb)) left in 1 984 KiB) |"
  } | tee -a "$GITHUB_STEP_SUMMARY"
  echo "== zrh-mp10: size by owner (top 60)"; cat target/zrh-mp10-size.txt
  grep -E "^\.(iram0\.text|dram0\.(data|bss)|flash\.(text|rodata)) " target/zrh-mp10-sections.txt
}

# hub-release.yml's assembly: the full flash image (its own bootloader, the S3's 16 MB table, otadata, its
# updater, the app; padded to 16 MB), the parts, its manifest entry (installed by the web flasher with an
# erase, gated as untested).
step_release_images() {
  version=$(sed -n 's/^version = "\(.*\)"$/\1/p' firmware/hub/Cargo.toml | head -1)
  # The registry's target dir (target-mp10/, boards/images): this job builds into target/.
  rm -rf target-mp10 && ln -s target target-mp10
  # A fresh output directory: release-images.py reuses an updater image it finds there (a local lane keeps target/).
  rm -rf target/release-dryrun-mp10
  python3 tools/release-images.py --version "$version" --tag "hub-v$version" --commit "$GITHUB_SHA" --boards mp10 --out target/release-dryrun-mp10
  # The manifest against its committed snapshot (stamps normalized; RFC 0001): an unintended change fails here.
  python3 tools/manifest-golden.py --check target/release-dryrun-mp10/release-manifest-full.json tools/golden/release-manifest-mp10.json
  ls -l target/release-dryrun-mp10
  jq -e '.boards[0] | .id == "sonoff-dongle-mp10" and .firmware == "zrh-mp10" and .web_install == true and .usb_erase == true and .experimental == true and .hardware_tested == false and .flash == ["full"] and .files.full.size == 16777216 and .layout == "safeboot-16mb" and .psram == "octal"' target/release-dryrun-mp10/release-manifest-full.json
  test -f "target/release-dryrun-mp10/zrh-mp10-$version-app.bin"
  test -f "target/release-dryrun-mp10/zrh-mp10-$version-full.bin"
  ls target/release-dryrun-mp10/zrh-safeboot-*-mp10.bin
}

ci_main "$@"
