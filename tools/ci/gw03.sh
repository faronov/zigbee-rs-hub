#!/usr/bin/env bash
# The CI job `gw03` (.github/workflows/ci.yml): zrh-gw03 and its updater (the lite edition's EZSP image, 4 MB classic ESP32 without PSRAM; eWeLink ZB-GW03, field-tested board profile).
# ci.yml runs each step (tools/ci/gw03.sh <step>), and so does the local pre-push check (docs/ci.md).
. "$(dirname "$0")/lib.sh"

# Rust's heap is partly in IRAM (firmware/gateway/sdkconfig.iram-heap, docs/iram-heap.md), where S32C1I and
# the FPU's loads and stores corrupt data instead of trapping: the target has both, the image's flags remove
# both. Whether they are gone from the image: iram_heap below.
step_s32c1i_flag() {
  default=$(rustc +"$ESP_TOOLCHAIN" --print cfg --target xtensa-esp32-espidf)
  flagged=$(rustc +"$ESP_TOOLCHAIN" --print cfg --target xtensa-esp32-espidf -C target-feature=-s32c1i,-fp 2>/dev/null)
  for f in s32c1i fp; do
    grep -qx "target_feature=\"$f\"" <<<"$default"
    if grep -qx "target_feature=\"$f\"" <<<"$flagged"; then echo "-$f did not remove the feature"; exit 1; fi
  done
  grep -q '"target-feature=-s32c1i,-fp"' firmware/gw03/.cargo/config.toml
}

# Nothing in the linked image corrupts data in IRAM (docs/iram-heap.md), and the scan for it works:
# it finds S32C1I and the FPU in each function of the control, Rust built without the flags. And the
# one Rust function that runs with the flash caches off is in IRAM and calls and loads nothing.
iram_heap() {
  od="$(find .embuild/espressif/tools -name xtensa-esp32-elf-objdump -type f | head -1)"
  tools/check-iram-heap.py "$od" target/xtensa-esp32-espidf/release/zrh-gw03
  cargo +"$ESP_TOOLCHAIN" rustc -q --release -Zbuild-std=core --target xtensa-esp32-none-elf --manifest-path tools/s32c1i-control/Cargo.toml --target-dir target/s32c1i-control -- --emit=obj -Zfunction-sections=no
  tools/check-iram-heap.py --control "$od" target/s32c1i-control/xtensa-esp32-none-elf/release/deps/s32c1i_control-*.o
  tools/check-iram-fn.py "$od" target/xtensa-esp32-espidf/release/zrh-gw03 'zrh_gateway::lines::write_with_flash_idle'
}

step_build() {
  (cd firmware/gw03 && ../../tools/ci-retry-download.sh cargo build --release && ../../tools/save-sdkconfig.sh target zrh-gw03 zrh-gw03)
  iram_heap
}

# firmware/safeboot for xtensa-esp32-espidf with the feature board-gw03: its LAN8720's address and power
# line, zrh-gw03- images for 4 MB only, kept in target-safeboot-gw03/ (release-images.py reads it there).
step_build_updater() {
  tools/ci-retry-download.sh tools/build-hub-firmware.sh --layout safeboot-gw03
}

step_stacks() {
  tools/check-gateway-stacks.sh "$(find .embuild/espressif/tools -name xtensa-esp32-elf-objdump -type f | head -1)" target/xtensa-esp32-espidf/release/zrh-gw03 lite
  tools/check-wifi-timer-guard.py "$(find .embuild/espressif/tools -name xtensa-esp32-elf-objdump -type f | head -1)" target/xtensa-esp32-espidf/release/zrh-gw03 target-safeboot-gw03/xtensa-esp32-espidf/release/zrh-safeboot
}

# The lite settings (no PSRAM, no TLS, 4 MB, a bootloader with app rollback); the EZSP backend alone (no
# ZRHP host core, no ZNP, no MG24 tools or files region, no TI ROM loader), no MQTT or remote radio; the
# app image (DIO 40 MHz, 4 MB) within the 2 880 KiB app slot with at least 128 KiB left, the updater
# within its 896 KiB factory slot (size gates); size by owner.
step_check_size() {
  need_esptool
  cfg="$(ls -t target/xtensa-esp32-espidf/release/build/esp-idf-sys-*/out/sdkconfig | head -1)"
  grep -q 'CONFIG_APP_PROJECT_VER="zrh-gw03-' "$cfg"
  python3 -c 'import importlib.util,sys; s=importlib.util.spec_from_file_location("r","tools/release-images.py"); m=importlib.util.module_from_spec(s); s.loader.exec_module(m); m.check_lite_sdkconfig(open(sys.argv[1]).read())' "$cfg"
  for f in json-migration examples; do
    if (cd firmware/gw03 && cargo tree -e features -i hub-app) | grep -q "hub-app feature \"$f\""; then
      echo "$f in firmware/gw03"; exit 1
    fi
  done
  nm="$(find .embuild/espressif/tools -name xtensa-esp32-elf-nm -type f | head -1)"
  tools="$(dirname "$nm")"
  elf=target/xtensa-esp32-espidf/release/zrh-gw03
  syms=$("$nm" -C "$elf")
  for s in mbedtls_ssl_handshake _dtoa_r _strtod_l mbedtls_aria_ esp_mqtt_client_init esp_psram_init 'hub_mqtt::' 'hub_link::' 'hub_ncp::' 'zigbee_zrhp::' \
           'hub_znp::' 'zrh_gateway::ncp::' 'zrh_gateway::files::' 'zrh_gateway::bsl::' 'zrh_gateway::tiflash::' \
           '>::recheck_configure' 'hub_devices::hub::ace::'; do
    if grep -q "$s" <<<"$syms"; then echo "$s linked into zrh-gw03"; exit 1; fi
  done
  # WPA2-Personal and protected management frames still need these.
  for s in mbedtls_sha1_starts mbedtls_sha256_starts mbedtls_cipher_cmac_starts; do
    grep -q "$s" <<<"$syms" || { echo "zrh-gw03 has no $s"; exit 1; }
  done
  # The EFR32's streamed flasher (geckoflash: the sealed-GBL check, the pinned images' SHA-256 and the Gecko
  # bootloader's transfer; the first pass's Ledger lives in geckoflash::Check).
  for s in 'hub_ezsp::' 'EzspCoordinator as hub_coord::coord::Coordinator' 'zrh_gateway::geckoflash::job_thread' \
           'hub_core::gecko::stream::StreamError' 'zrh_gateway::geckoflash::Check' 'hub_core::gecko::pinned::'; do
    grep -q "$s" <<<"$syms" || { echo "zrh-gw03 has no $s"; exit 1; }
  done
  tools/make-partition-table.sh firmware/lite/partitions-safeboot.csv target/partitions-gw03.bin 4MB
  CHIP=esp32 FLASH_SIZE=4MB FLASH_FREQ=40m MAX_APP_BYTES=2949120 tools/make-app-image.sh release target/zrh-gw03-app.bin zrh-gw03
  esptool --chip esp32 image-info target/zrh-gw03-app.bin | grep -q "App version: zrh-gw03-[0-9]"
  app=$(fsize target/zrh-gw03-app.bin)
  if [ $((2949120 - app)) -lt 131072 ]; then echo "zrh-gw03: $app B leaves less than 128 KiB of the 2 880 KiB slot"; exit 1; fi
  TARGET_DIR=target-safeboot-gw03 CHIP=esp32 FLASH_SIZE=4MB FLASH_FREQ=40m MAX_APP_BYTES=917504 tools/make-app-image.sh release target/zrh-safeboot-gw03.bin zrh-safeboot
  tools/check-safeboot-ram.sh target-safeboot-gw03/xtensa-esp32-espidf/release/zrh-safeboot zrh-safeboot-gw03
  mkdir -p target/size
  PATH="$tools:$PATH" NM=xtensa-esp32-elf-nm CPPFILT=xtensa-esp32-elf-c++filt \
    python3 tools/size-report.py --top 60 "$elf" \
      --record target/size/zrh-gw03.json --image zrh-gw03 --app-bin target/zrh-gw03-app.bin --slot 2949120 --reserve 131072 > target/zrh-gw03-size.txt
  "$tools/xtensa-esp32-elf-size" -A "$elf" > target/zrh-gw03-sections.txt
  cp "$elf" target/zrh-gw03.elf
  sec() { awk -v s="$1" '$1==s {print $2}' target/zrh-gw03-sections.txt; }
  sb=$(fsize target/zrh-safeboot-gw03.bin)
  {
    echo "### zrh-gw03 (eWeLink ZB-GW03)"
    echo
    echo "| Bytes | zrh-gw03 |"
    echo "|---|---:|"
    echo "| App image | $app |"
    echo "| Left in the 2 880 KiB slot | $((2949120 - app)) |"
    echo "| Static internal DRAM (.dram0.data + .bss) | $(( $(sec .dram0.data) + $(sec .dram0.bss) )) |"
    echo "| IRAM (.iram0.text) | $(sec .iram0.text) |"
    echo "| Its updater (zrh-safeboot, board-gw03) | $sb ($((917504 - sb)) left in 896 KiB) |"
  } | tee -a "$GITHUB_STEP_SUMMARY"
  echo "== zrh-gw03: size by owner (top 60)"; cat target/zrh-gw03-size.txt
  grep -E "^\.(iram0\.text|dram0\.(data|bss)|flash\.(text|rodata)) " target/zrh-gw03-sections.txt
}

# hub-release.yml's assembly: the full flash image (its own bootloader, the lite table, otadata, its
# updater, the app; padded to 4 MB), the parts, its manifest entry (listed with manual steps, experimental,
# field-tested).
step_release_images() {
  version=$(sed -n 's/^version = "\(.*\)"$/\1/p' firmware/hub/Cargo.toml | head -1)
  # The registry's target dir (target-gw03/, boards/images): this job builds into target/.
  rm -rf target-gw03 && ln -s target target-gw03
  # A fresh output directory: release-images.py reuses an updater image it finds there (a local lane keeps target/).
  rm -rf target/release-dryrun-gw03
  python3 tools/release-images.py --version "$version" --tag "hub-v$version" --commit "$GITHUB_SHA" --boards gw03 --out target/release-dryrun-gw03
  # The manifest against its committed snapshot (stamps normalized; RFC 0001): an unintended change fails here.
  python3 tools/manifest-golden.py --check target/release-dryrun-gw03/release-manifest-full.json tools/golden/release-manifest-gw03.json
  ls -l target/release-dryrun-gw03
  jq -e '.boards[0] | .id == "eachen-zb-gw03" and .web_install == false and .experimental == true and .hardware_tested == true and .flash == ["full"] and .files.full.size == 4194304 and .layout == "safeboot-lite-4mb"' target/release-dryrun-gw03/release-manifest-full.json
}

ci_main "$@"
