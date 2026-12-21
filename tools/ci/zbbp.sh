#!/usr/bin/env bash
# The CI job `zbbp` (.github/workflows/ci.yml): zrh-zbbp and its updater (lite edition with PSRAM support, 4 MB classic ESP32 + 2 MB PSRAM; SONOFF Zigbee Bridge Pro, field-tested board profile).
# ci.yml runs each step (tools/ci/zbbp.sh <step>), and so does the local pre-push check (docs/ci.md).
. "$(dirname "$0")/lib.sh"

# zrh-lite-znp's features with PSRAM support: its Rust heap goes to PSRAM, so its Rust atomics
# must not use S32C1I (as zrh-donglem's).
step_s32c1i_flag() {
  grep -q '"target-feature=-s32c1i"' firmware/zbbp/.cargo/config.toml
}

step_build() {
  cd firmware/zbbp
  ../../tools/ci-retry-download.sh cargo build --release
  ../../tools/save-sdkconfig.sh target zrh-zbbp zrh-zbbp
}

# firmware/safeboot for xtensa-esp32-espidf with the feature board-zbbp: Wi-Fi only, kept in
# target-safeboot-zbbp/ (release-images.py reads it there).
step_build_updater() {
  tools/ci-retry-download.sh tools/build-hub-firmware.sh --layout safeboot-zbbp
}

step_s32c1i() {
  tools/check-s32c1i.sh "$(find .embuild/espressif/tools -name xtensa-esp32-elf-objdump -type f | head -1)" target/xtensa-esp32-espidf/release/zrh-zbbp
}

step_stacks() {
  tools/check-gateway-stacks.sh "$(find .embuild/espressif/tools -name xtensa-esp32-elf-objdump -type f | head -1)" target/xtensa-esp32-espidf/release/zrh-zbbp psram
  tools/check-wifi-timer-guard.py "$(find .embuild/espressif/tools -name xtensa-esp32-elf-objdump -type f | head -1)" target/xtensa-esp32-espidf/release/zrh-zbbp target-safeboot-zbbp/xtensa-esp32-espidf/release/zrh-safeboot
}

# PSRAM support on the board's pins (GPIO18/GPIO5), chip revision 3, no TLS, 4 MB, a bootloader
# with app rollback; no EZSP, MQTT, remote radio or ZRHP host; the app image (DIO 40 MHz, chip
# v3.0+) within the 2 880 KiB app slot and the updater within its 896 KiB factory slot.
step_check_size() {
  need_esptool
  cfg="$(ls -t target/xtensa-esp32-espidf/release/build/esp-idf-sys-*/out/sdkconfig | head -1)"
  python3 -c 'import importlib.util,sys; s=importlib.util.spec_from_file_location("r","tools/release-images.py"); m=importlib.util.module_from_spec(s); s.loader.exec_module(m); m.check_zbbp_sdkconfig(open(sys.argv[1]).read())' "$cfg"
  # The built-in examples: loaded with its PSRAM (hub-app examples).
  (cd firmware/zbbp && cargo tree -e features -i hub-app) | grep -q 'hub-app feature "examples"'
  nm="$(find .embuild/espressif/tools -name xtensa-esp32-elf-nm -type f | head -1)"
  tools="$(dirname "$nm")"
  elf=target/xtensa-esp32-espidf/release/zrh-zbbp
  syms=$("$nm" -C "$elf")
  for s in mbedtls_ssl_handshake esp_mqtt_client_init 'hub_ezsp::' 'hub_mqtt::' 'hub_link::' 'hub_ncp::' 'zigbee_zrhp::'; do
    if grep -q "$s" <<<"$syms"; then echo "$s linked into zrh-zbbp"; exit 1; fi
  done
  grep -q 'hub_znp::' <<<"$syms"
  # The PSRAM's bring-up with the chip's reset (firmware/zbbp/components/zbbp_psram, wrapped in build.rs).
  for s in __wrap_esp_psram_impl_enable __wrap_esp_psram_extram_test; do
    grep -q " T $s\$" <<<"$syms" || { echo "$s not linked into zrh-zbbp"; exit 1; }
  done
  CHIP=esp32 FLASH_SIZE=4MB FLASH_FREQ=40m MIN_REV_FULL=300 MAX_APP_BYTES=2949120 tools/make-app-image.sh release target/zrh-zbbp-app.bin zrh-zbbp
  esptool --chip esp32 image-info target/zrh-zbbp-app.bin | grep -q "App version: zrh-zbbp-[0-9]"
  TARGET_DIR=target-safeboot-zbbp CHIP=esp32 FLASH_SIZE=4MB FLASH_FREQ=40m MAX_APP_BYTES=917504 tools/make-app-image.sh release target/zrh-safeboot-zbbp.bin zrh-safeboot
  tools/check-safeboot-ram.sh target-safeboot-zbbp/xtensa-esp32-espidf/release/zrh-safeboot zrh-safeboot-zbbp
  mkdir -p target/size
  PATH="$tools:$PATH" NM=xtensa-esp32-elf-nm CPPFILT=xtensa-esp32-elf-c++filt \
    python3 tools/size-report.py --top 60 "$elf" \
      --record target/size/zrh-zbbp.json --image zrh-zbbp --app-bin target/zrh-zbbp-app.bin --slot 2949120 > target/zrh-zbbp-size.txt
  "$tools/xtensa-esp32-elf-size" -A "$elf" > target/zrh-zbbp-sections.txt
  cp "$elf" target/zrh-zbbp.elf
  sec() { awk -v s="$1" '$1==s {print $2}' target/zrh-zbbp-sections.txt; }
  app=$(fsize target/zrh-zbbp-app.bin) sb=$(fsize target/zrh-safeboot-zbbp.bin)
  {
    echo "### zrh-zbbp (SONOFF Zigbee Bridge Pro)"
    echo
    echo "| Bytes | zrh-zbbp |"
    echo "|---|---:|"
    echo "| App image | $app |"
    echo "| Left in the 2 880 KiB slot | $((2949120 - app)) |"
    echo "| Static internal DRAM (.dram0.data + .bss) | $(( $(sec .dram0.data) + $(sec .dram0.bss) )) |"
    echo "| IRAM (.iram0.text) | $(sec .iram0.text) |"
    echo "| Its updater (zrh-safeboot, Wi-Fi only) | $sb ($((917504 - sb)) left in 896 KiB) |"
  } | tee -a "$GITHUB_STEP_SUMMARY"
  echo "== zrh-zbbp: size by owner (top 60)"; cat target/zrh-zbbp-size.txt
}

# hub-release.yml's assembly: the full flash image (its own bootloader, the lite table, otadata,
# its updater, the app; padded to 4 MB), the parts, its manifest entry.
step_release_images() {
  version=$(sed -n 's/^version = "\(.*\)"$/\1/p' firmware/hub/Cargo.toml | head -1)
  # The registry's target dir (target-zbbp/, boards/images): this job builds into target/.
  rm -rf target-zbbp && ln -s target target-zbbp
  # A fresh output directory: release-images.py reuses an updater image it finds there (a local lane keeps target/).
  rm -rf target/release-dryrun-zbbp
  python3 tools/release-images.py --version "$version" --tag "hub-v$version" --commit "$GITHUB_SHA" --boards zbbp --out target/release-dryrun-zbbp
  # The manifest against its committed snapshot (stamps normalized; RFC 0001): an unintended change fails here.
  python3 tools/manifest-golden.py --check target/release-dryrun-zbbp/release-manifest-full.json tools/golden/release-manifest-zbbp.json
  ls -l target/release-dryrun-zbbp
  jq -e '.boards[0] | .id == "zbbridge-pro" and .web_install == false and (has("usb_erase") | not)' target/release-dryrun-zbbp/release-manifest-full.json
}

# Last (it builds the ELF again): the full catalog's code (hub-app catalog-full) left out, as in the lite
# images; the same image with it, side by side.
step_catalog_full_size() {
  row=$(tools/catalog-full-size.sh zrh-zbbp)
  {
    echo "### The full catalog's code in zrh-zbbp (left out: no bank slots, no web tools)"
    echo
    echo "| Image | App image (shipped) | With catalog-full | Difference | .flash.text + .flash.rodata |"
    echo "|---|---:|---:|---:|---:|"
    echo "$row"
  } | tee -a "$GITHUB_STEP_SUMMARY"
}

ci_main "$@"
