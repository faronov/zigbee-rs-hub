#!/usr/bin/env bash
# The CI job `s3mg21` (.github/workflows/ci.yml): zrh-s3-mg21 and its updater (the gateway firmware on EZSP for the Egony S3-MG21's ESP32-S3, 4 MB + 2 MB quad PSRAM; untested board profile), and zrh-s3-mg21-usj and its updater (the same for a V5LAN rev1.1S without the CH340C: the console on USB-Serial-JTAG).
# ci.yml runs each step (tools/ci/s3mg21.sh <step>), and so does the local pre-push check (docs/ci.md).
. "$(dirname "$0")/lib.sh"

# Its Rust heap is in PSRAM: Rust atomics must not use S32C1I (as tbr-hub's).
step_s32c1i_flag() {
  grep -q '"target-feature=-s32c1i"' firmware/s3mg21/.cargo/config.toml
  grep -q '"target-feature=-s32c1i"' firmware/s3mg21-usj/.cargo/config.toml
}

# What both images link (the same gateway features): the EZSP backend alone with the streamed Gecko flasher
# (no ZRHP host core, no ZNP, no MG24 tools or files region, no TI ROM loader, no Ethernet, no remote radio),
# the MQTT bridge on its own client (no esp-mqtt, no TLS), the hubdata store, PSRAM.
s3mg21_symbols() {  # ELF, image name
  syms=$("$nm" -C "$1")
  for s in mbedtls_ssl_handshake _dtoa_r _strtod_l mbedtls_sha512_ mbedtls_gcm_ esp_aes_gcm_ mbedtls_aria_ \
           esp_mqtt_client_init 'hub_link::' 'hub_ncp::' 'zigbee_zrhp::' 'hub_znp::' \
           'zrh_gateway::ncp::' 'zrh_gateway::files::' 'zrh_gateway::bsl::' 'zrh_gateway::tiflash::' 'zrh_gateway::eth::'; do
    if grep -q "$s" <<<"$syms"; then echo "$s linked into $2"; exit 1; fi
  done
  for s in 'hub_ezsp::' 'EzspCoordinator as hub_coord::coord::Coordinator' 'zrh_gateway::geckoflash::job_thread' \
           'hub_core::gecko::stream::StreamError' 'hub_core::gecko::pinned::' 'hub_mqtt::' 'zrh_gateway::hubdata::ram_only_reason' \
           esp_psram_init mbedtls_sha1_starts mbedtls_sha256_starts mbedtls_cipher_cmac_starts; do
    grep -q "$s" <<<"$syms" || { echo "$2 has no $s"; exit 1; }
  done
}

step_build() {
  cd firmware/s3mg21
  ../../tools/ci-retry-download.sh cargo build --release
  ../../tools/save-sdkconfig.sh target zrh-s3-mg21 zrh-s3-mg21
}

# firmware/safeboot for the S3 with the feature board-s3mg21 (zrh-s3-mg21- images for 4 MB, the hub's
# settings in the gateway's namespace) and firmware/safeboot/sdkconfig.s3mg21 (its console on UART0), in
# target-safeboot-s3mg21/ (release-images.py reads it there).
step_build_updater() {
  tools/ci-retry-download.sh tools/build-hub-firmware.sh --layout safeboot-s3mg21
}

step_s32c1i() {
  tools/check-s32c1i.sh "$(find .embuild/espressif/tools -name xtensa-esp32s3-elf-objdump -type f | head -1)" target/xtensa-esp32s3-espidf/release/zrh-s3-mg21
}

# The PSRAM profile (its app runs only with PSRAM); the EZSP worker's default stack.
step_stacks() {
  tools/check-gateway-stacks.sh "$(find .embuild/espressif/tools -name xtensa-esp32s3-elf-objdump -type f | head -1)" target/xtensa-esp32s3-espidf/release/zrh-s3-mg21 psram
  tools/check-wifi-timer-guard.py "$(find .embuild/espressif/tools -name xtensa-esp32s3-elf-objdump -type f | head -1)" target/xtensa-esp32s3-espidf/release/zrh-s3-mg21 target-safeboot-s3mg21/xtensa-esp32s3-espidf/release/zrh-safeboot
}

# Its settings (quad PSRAM, no TLS, 4 MB, a bootloader with app rollback, the console on UART0); the EZSP
# backend alone with the streamed Gecko flasher (no ZRHP host core, no ZNP, no MG24 tools or files region,
# no TI ROM loader, no Ethernet, no remote radio), the MQTT bridge on its own client (no esp-mqtt); the app
# image (DIO 80 MHz, 4 MB) within the 2 944 KiB app slot with at least 64 KiB left, the updater within its
# 832 KiB factory slot (size gates); size by owner.
step_check_size() {
  need_esptool
  cfg="$(ls -t target/xtensa-esp32s3-espidf/release/build/esp-idf-sys-*/out/sdkconfig | head -1)"
  grep -q 'CONFIG_APP_PROJECT_VER="zrh-s3-mg21-' "$cfg"
  python3 -c 'import importlib.util,sys; s=importlib.util.spec_from_file_location("r","tools/release-images.py"); m=importlib.util.module_from_spec(s); s.loader.exec_module(m); m.check_s3mg21_sdkconfig(open(sys.argv[1]).read())' "$cfg"
  sbcfg="$(ls -t target-safeboot-s3mg21/xtensa-esp32s3-espidf/release/build/esp-idf-sys-*/out/sdkconfig | head -1)"
  grep -qx 'CONFIG_ESP_CONSOLE_UART_DEFAULT=y' "$sbcfg"
  (cd firmware/s3mg21 && cargo tree -e features -i hub-app) | grep -q 'hub-app feature "examples"'
  if (cd firmware/s3mg21 && cargo tree -e features -i hub-app) | grep -q 'hub-app feature "json-migration"'; then
    echo "json-migration in firmware/s3mg21"; exit 1
  fi
  nm="$(find .embuild/espressif/tools -name xtensa-esp32s3-elf-nm -type f | head -1)"
  tools="$(dirname "$nm")"
  elf=target/xtensa-esp32s3-espidf/release/zrh-s3-mg21
  s3mg21_symbols "$elf" zrh-s3-mg21
  tools/make-partition-table.sh firmware/hub/partitions-4mb.csv target/partitions-s3mg21.bin 4MB
  FLASH_SIZE=4MB MAX_APP_BYTES=3014656 tools/make-app-image.sh release target/zrh-s3-mg21-app.bin zrh-s3-mg21
  esptool --chip esp32s3 image-info target/zrh-s3-mg21-app.bin | grep -q "App version: zrh-s3-mg21-[0-9]"
  app=$(fsize target/zrh-s3-mg21-app.bin)
  if [ $((3014656 - app)) -lt 65536 ]; then echo "zrh-s3-mg21: $app B leaves less than 64 KiB of the 2 944 KiB slot"; exit 1; fi
  TARGET_DIR=target-safeboot-s3mg21 FLASH_SIZE=4MB MAX_APP_BYTES=851968 tools/make-app-image.sh release target/zrh-safeboot-s3mg21.bin zrh-safeboot
  mkdir -p target/size
  PATH="$tools:$PATH" NM=xtensa-esp32s3-elf-nm CPPFILT=xtensa-esp32s3-elf-c++filt \
    python3 tools/size-report.py --top 60 "$elf" \
      --record target/size/zrh-s3-mg21.json --image zrh-s3-mg21 --app-bin target/zrh-s3-mg21-app.bin --slot 3014656 --reserve 65536 > target/zrh-s3-mg21-size.txt
  "$tools/xtensa-esp32s3-elf-size" -A "$elf" > target/zrh-s3-mg21-sections.txt
  cp "$elf" target/zrh-s3-mg21.elf
  sec() { awk -v s="$1" '$1==s {print $2}' target/zrh-s3-mg21-sections.txt; }
  sb=$(fsize target/zrh-safeboot-s3mg21.bin)
  {
    echo "### zrh-s3-mg21 (Egony S3-MG21)"
    echo
    echo "| Bytes | zrh-s3-mg21 |"
    echo "|---|---:|"
    echo "| App image | $app |"
    echo "| Left in the 2 944 KiB slot | $((3014656 - app)) |"
    echo "| Static internal DRAM (.dram0.data + .bss) | $(( $(sec .dram0.data) + $(sec .dram0.bss) )) |"
    echo "| IRAM (.iram0.text) | $(sec .iram0.text) |"
    echo "| Its updater (zrh-safeboot, board-s3mg21) | $sb ($((851968 - sb)) left in 832 KiB) |"
  } | tee -a "$GITHUB_STEP_SUMMARY"
  echo "== zrh-s3-mg21: size by owner (top 60)"; cat target/zrh-s3-mg21-size.txt
  grep -E "^\.(iram0\.text|dram0\.(data|bss)|flash\.(text|rodata)) " target/zrh-s3-mg21-sections.txt
}

# zrh-s3-mg21-usj: firmware/s3mg21-usj (firmware/s3mg21's settings, then the console on USB-Serial-JTAG) in
# target-s3mg21-usj/, where release-images.py reads it (another sdkconfig than target/'s zrh-s3-mg21).
step_build_usj() {
  cd firmware/s3mg21-usj
  CARGO_TARGET_DIR="$ROOT/target-s3mg21-usj" ../../tools/ci-retry-download.sh cargo build --release
  ../../tools/save-sdkconfig.sh target-s3mg21-usj zrh-s3-mg21-usj zrh-s3-mg21-usj
}

# firmware/safeboot with the feature board-s3mg21-usj (the board id s3-mg21-usj; its console on USB-Serial-JTAG,
# the updater's S3 default), in target-safeboot-s3mg21-usj/.
step_build_updater_usj() {
  tools/ci-retry-download.sh tools/build-hub-firmware.sh --layout safeboot-s3mg21-usj
}

step_s32c1i_usj() {
  tools/check-s32c1i.sh "$(find .embuild/espressif/tools -name xtensa-esp32s3-elf-objdump -type f | head -1)" target-s3mg21-usj/xtensa-esp32s3-espidf/release/zrh-s3-mg21-usj
}

step_stacks_usj() {
  tools/check-gateway-stacks.sh "$(find .embuild/espressif/tools -name xtensa-esp32s3-elf-objdump -type f | head -1)" target-s3mg21-usj/xtensa-esp32s3-espidf/release/zrh-s3-mg21-usj psram
  tools/check-wifi-timer-guard.py "$(find .embuild/espressif/tools -name xtensa-esp32s3-elf-objdump -type f | head -1)" target-s3mg21-usj/xtensa-esp32s3-espidf/release/zrh-s3-mg21-usj target-safeboot-s3mg21-usj/xtensa-esp32s3-espidf/release/zrh-safeboot
}

# zrh-s3-mg21's settings and code but the console on USB-Serial-JTAG (the app's and the updater's); the same
# size gates.
step_check_size_usj() {
  need_esptool
  cfg="$(ls -t target-s3mg21-usj/xtensa-esp32s3-espidf/release/build/esp-idf-sys-*/out/sdkconfig | head -1)"
  grep -q 'CONFIG_APP_PROJECT_VER="zrh-s3-mg21-usj-' "$cfg"
  python3 -c 'import importlib.util,sys; s=importlib.util.spec_from_file_location("r","tools/release-images.py"); m=importlib.util.module_from_spec(s); s.loader.exec_module(m); m.check_s3mg21_sdkconfig(open(sys.argv[1]).read(), m.S3MG21_USJ)' "$cfg"
  sbcfg="$(ls -t target-safeboot-s3mg21-usj/xtensa-esp32s3-espidf/release/build/esp-idf-sys-*/out/sdkconfig | head -1)"
  grep -qx 'CONFIG_ESP_CONSOLE_USB_SERIAL_JTAG=y' "$sbcfg"
  (cd firmware/s3mg21-usj && cargo tree -e features -i hub-app) | grep -q 'hub-app feature "examples"'
  nm="$(find .embuild/espressif/tools -name xtensa-esp32s3-elf-nm -type f | head -1)"
  tools="$(dirname "$nm")"
  elf=target-s3mg21-usj/xtensa-esp32s3-espidf/release/zrh-s3-mg21-usj
  s3mg21_symbols "$elf" zrh-s3-mg21-usj
  # The console's USB-Serial-JTAG driver (firmware/gateway `console`).
  grep -q " usb_serial_jtag_driver_install$" <<<"$("$nm" "$elf")" || { echo "zrh-s3-mg21-usj has no USB-Serial-JTAG console driver"; exit 1; }
  TARGET_DIR=target-s3mg21-usj FLASH_SIZE=4MB MAX_APP_BYTES=3014656 tools/make-app-image.sh release target/zrh-s3-mg21-usj-app.bin zrh-s3-mg21-usj
  esptool --chip esp32s3 image-info target/zrh-s3-mg21-usj-app.bin | grep -q "App version: zrh-s3-mg21-usj-[0-9]"
  app=$(fsize target/zrh-s3-mg21-usj-app.bin)
  if [ $((3014656 - app)) -lt 65536 ]; then echo "zrh-s3-mg21-usj: $app B leaves less than 64 KiB of the 2 944 KiB slot"; exit 1; fi
  TARGET_DIR=target-safeboot-s3mg21-usj FLASH_SIZE=4MB MAX_APP_BYTES=851968 tools/make-app-image.sh release target/zrh-safeboot-s3mg21-usj.bin zrh-safeboot
  mkdir -p target/size
  PATH="$tools:$PATH" NM=xtensa-esp32s3-elf-nm CPPFILT=xtensa-esp32s3-elf-c++filt \
    python3 tools/size-report.py --top 60 "$elf" \
      --record target/size/zrh-s3-mg21-usj.json --image zrh-s3-mg21-usj --app-bin target/zrh-s3-mg21-usj-app.bin --slot 3014656 --reserve 65536 > target/zrh-s3-mg21-usj-size.txt
  "$tools/xtensa-esp32s3-elf-size" -A "$elf" > target/zrh-s3-mg21-usj-sections.txt
  cp "$elf" target/zrh-s3-mg21-usj.elf
  sec() { awk -v s="$1" '$1==s {print $2}' target/zrh-s3-mg21-usj-sections.txt; }
  sb=$(fsize target/zrh-safeboot-s3mg21-usj.bin)
  {
    echo "### zrh-s3-mg21-usj (Egony S3-MG21, V5LAN rev1.1S: the console on USB-Serial-JTAG)"
    echo
    echo "| Bytes | zrh-s3-mg21-usj |"
    echo "|---|---:|"
    echo "| App image | $app |"
    echo "| Left in the 2 944 KiB slot | $((3014656 - app)) |"
    echo "| Static internal DRAM (.dram0.data + .bss) | $(( $(sec .dram0.data) + $(sec .dram0.bss) )) |"
    echo "| IRAM (.iram0.text) | $(sec .iram0.text) |"
    echo "| Its updater (zrh-safeboot, board-s3mg21-usj) | $sb ($((851968 - sb)) left in 832 KiB) |"
  } | tee -a "$GITHUB_STEP_SUMMARY"
  echo "== zrh-s3-mg21-usj: size by owner (top 60)"; cat target/zrh-s3-mg21-usj-size.txt
  grep -E "^\.(iram0\.text|dram0\.(data|bss)|flash\.(text|rodata)) " target/zrh-s3-mg21-usj-sections.txt
}

# hub-release.yml's assembly, for both images: the full flash image (its own bootloader, the S3's 4 MB table,
# otadata, its updater, the app; padded to 4 MB), the parts, its manifest entry (installed by the web flasher
# with an erase; zrh-s3-mg21 gated as untested).
step_release_images() {
  version=$(sed -n 's/^version = "\(.*\)"$/\1/p' firmware/hub/Cargo.toml | head -1)
  # The registry's target dir (target-s3mg21/, boards/images): this job builds into target/.
  rm -rf target-s3mg21 && ln -s target target-s3mg21
  # A fresh output directory: release-images.py reuses an updater image it finds there (a local lane keeps target/).
  rm -rf target/release-dryrun-s3mg21
  python3 tools/release-images.py --version "$version" --tag "hub-v$version" --commit "$GITHUB_SHA" --boards s3mg21 --out target/release-dryrun-s3mg21
  # The manifest against its committed snapshot (stamps normalized; RFC 0001): an unintended change fails here.
  python3 tools/manifest-golden.py --check target/release-dryrun-s3mg21/release-manifest-full.json tools/golden/release-manifest-s3mg21.json
  ls -l target/release-dryrun-s3mg21
  jq -e '.boards[0] | .id == "s3-mg21" and .firmware == "zrh-s3-mg21" and .web_install == true and .usb_erase == true and .experimental == true and .hardware_tested == false and .flash == ["full"] and .files.full.size == 4194304 and .layout == "safeboot-4mb" and .psram == "quad"' target/release-dryrun-s3mg21/release-manifest-full.json
  test -f "target/release-dryrun-s3mg21/zrh-s3-mg21-$version-app.bin"
  test -f "target/release-dryrun-s3mg21/zrh-s3-mg21-$version-full.bin"
  ls target/release-dryrun-s3mg21/zrh-safeboot-*-s3mg21.bin
  # zrh-s3-mg21-usj next to it: its own files and updater, field-reported (hardware_tested), still experimental.
  jq -e '.boards[1] | .id == "s3-mg21-usj" and .firmware == "zrh-s3-mg21-usj" and .web_install == true and .usb_erase == true and .experimental == true and .hardware_tested == true and .flash == ["full"] and .files.full.size == 4194304 and .layout == "safeboot-4mb" and .psram == "quad"' target/release-dryrun-s3mg21/release-manifest-full.json
  test -f "target/release-dryrun-s3mg21/zrh-s3-mg21-usj-$version-full.bin"
  ls target/release-dryrun-s3mg21/zrh-safeboot-*-s3mg21-usj.bin
}

ci_main "$@"
