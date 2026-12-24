#!/usr/bin/env bash
# The CI job `lite` (.github/workflows/ci.yml): zrh-lite, zrh-lite-znp and their updater (lite edition, 4 MB classic ESP32 without PSRAM; HMG-01 Plus, untested board profile), with zrh-tipoe (LilyGO T-Internet-POE, not released).
# ci.yml runs each step (tools/ci/lite.sh <step>), and so does the local pre-push check (docs/ci.md).
. "$(dirname "$0")/lib.sh"

# One variant after the other (they share the ESP-IDF build and differ
# only in the image name there): zrh-lite with the ZRHP backend (the
# zigbee-rs NCP on the radio), zrh-lite-znp with the ZNP backend (TI's
# Z-Stack on the radio).
step_build_lite() {
  (cd firmware/lite && ../../tools/ci-retry-download.sh cargo build --release && ../../tools/save-sdkconfig.sh target zrh-lite zrh-lite)
  ESP_TOOLCHAIN="$ESP_TOOLCHAIN" tools/check-iram-heap-image.sh lite
}

step_build_lite_znp() {
  (cd firmware/lite-znp && ../../tools/ci-retry-download.sh cargo build --release && ../../tools/save-sdkconfig.sh target zrh-lite-znp zrh-lite-znp)
  ESP_TOOLCHAIN="$ESP_TOOLCHAIN" tools/check-iram-heap-image.sh lite-znp
}

step_stacks() {
  od="$(find .embuild/espressif/tools -name xtensa-esp32-elf-objdump -type f | head -1)"
  for v in zrh-lite zrh-lite-znp; do
    echo "::group::$v"; tools/check-gateway-stacks.sh "$od" "target/xtensa-esp32-espidf/release/$v" lite
    tools/check-wifi-timer-guard.py "$od" "target/xtensa-esp32-espidf/release/$v"; echo "::endgroup::"
  done
}

# firmware/safeboot with the feature board-tipoe (the T-Internet-POE's profile, zrh-tipoe- images for
# 4 MB), kept in target-safeboot-tipoe/; before safeboot-lite, whose ELF stays in target-safeboot/.
step_build_tipoe_updater() {
  tools/ci-retry-download.sh tools/build-hub-firmware.sh --layout safeboot-tipoe
}

# firmware/safeboot for xtensa-esp32-espidf (target-safeboot/): LAN8720 with the HMG-01 Plus's
# pins (hub_core::profile::HMG01_PLUS) and the Wi-Fi station.
step_build_updater() {
  tools/ci-retry-download.sh tools/build-hub-firmware.sh --layout safeboot-lite
}

# Each: no PSRAM, no TLS, no EZSP, MQTT or remote radio, only its own
# backend, a bootloader with app rollback; the app image (DIO 40 MHz,
# 4 MB) within the 2 880 KiB app slot of the safeboot layout and the
# updater within its 896 KiB factory slot (size gates); size by owner.
step_check_size() {
  # No JSON migration reader of pre-0.5.0 device records (gateway
  # feature json-migration, in the 16 MB images' defaults only), no
  # built-in examples (hub-app examples: never loaded without PSRAM).
  for d in lite lite-znp; do
    for f in json-migration examples; do
      if (cd "firmware/$d" && cargo tree -e features -i hub-app) | grep -q "hub-app feature \"$f\""; then
        echo "$f in firmware/$d"; exit 1
      fi
    done
  done
  need_esptool
  nm="$(find .embuild/espressif/tools -name xtensa-esp32-elf-nm -type f | head -1)"
  tools="$(dirname "$nm")"
  # 0.5.0's interim table still builds (boards installed with it run newer images).
  tools/make-partition-table.sh firmware/lite/partitions.csv target/partitions-lite-interim.bin 4MB
  # The ESP-IDF configuration both were built with.
  cfg="$(ls -t target/xtensa-esp32-espidf/release/build/esp-idf-sys-*/out/sdkconfig | head -1)"
  if grep -qx 'CONFIG_SPIRAM=y' "$cfg"; then echo "PSRAM support in the lite images"; exit 1; fi
  # One core, no RTC memory among the DRAM (docs/iram-heap.md), and the lite settings.
  python3 -c 'import importlib.util,sys; s=importlib.util.spec_from_file_location("r","tools/release-images.py"); m=importlib.util.module_from_spec(s); s.loader.exec_module(m); m.check_lite_sdkconfig(open(sys.argv[1]).read())' "$cfg"
  grep -qx 'CONFIG_MBEDTLS_TLS_DISABLED=y' "$cfg"
  grep -qx 'CONFIG_ESPTOOLPY_FLASHSIZE="4MB"' "$cfg"
  grep -qx 'CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE=y' "$cfg"
  # The updater in the lite table's 896 KiB factory slot.
  TARGET_DIR=target-safeboot CHIP=esp32 FLASH_SIZE=4MB FLASH_FREQ=40m MAX_APP_BYTES=917504 tools/make-app-image.sh release target/zrh-safeboot-lite.bin zrh-safeboot
  # Its static DRAM, taken from the heap its online install runs on.
  tools/check-safeboot-ram.sh target-safeboot/xtensa-esp32-espidf/release/zrh-safeboot zrh-safeboot-lite
  tools/check-wifi-timer-guard.py "$(find .embuild/espressif/tools -name xtensa-esp32-elf-objdump -type f | head -1)" target-safeboot/xtensa-esp32-espidf/release/zrh-safeboot
  sb=$(fsize target/zrh-safeboot-lite.bin)
  echo "zrh-safeboot (lite): $sb bytes of 917504 ($((917504 - sb)) free)"
  for v in zrh-lite zrh-lite-znp; do
    echo "::group::$v"
    elf="target/xtensa-esp32-espidf/release/$v"
    syms=$("$nm" -C "$elf")
    case $v in
      zrh-lite) own='hub_ncp::'; other='hub_znp::' ;;
      zrh-lite-znp) own='hub_znp::'; other='hub_ncp:: zigbee_zrhp::' ;;
    esac
    for s in mbedtls_ssl_handshake _dtoa_r _strtod_l esp_mqtt_client_init 'hub_ezsp::' 'hub_mqtt::' 'hub_link::' $other; do
      if grep -q "$s" <<<"$syms"; then echo "$s linked into $v"; exit 1; fi
    done
    grep -q "$own" <<<"$syms" || { echo "$v has no $own"; exit 1; }
    grep -q ' T __wrap_esp_err_to_name$' <<<"$syms" || { echo "$v: esp_err_to_name not wrapped"; exit 1; }
    CHIP=esp32 FLASH_SIZE=4MB FLASH_FREQ=40m MAX_APP_BYTES=2949120 tools/make-app-image.sh release "target/$v-app.bin" "$v"
    esptool --chip esp32 image-info "target/$v-app.bin" | grep -q "App version: $v-[0-9]"
    mkdir -p target/size
    PATH="$tools:$PATH" NM=xtensa-esp32-elf-nm CPPFILT=xtensa-esp32-elf-c++filt \
      python3 tools/size-report.py --top 60 "$elf" \
        --record "target/size/$v.json" --image "$v" --app-bin "target/$v-app.bin" --slot 2949120 > "target/$v-size.txt"
    "$tools/xtensa-esp32-elf-size" -A "$elf" > "target/$v-sections.txt"
    cp "$elf" "target/$v.elf"
    echo "::endgroup::"
  done
}

# hub-release.yml's lite assembly: per image the full flash image (bootloader, table, otadata,
# the updater, the app; padded to 4 MB) and the app, the shared parts, their manifest entries.
step_release_images() {
  version=$(sed -n 's/^version = "\(.*\)"$/\1/p' firmware/hub/Cargo.toml | head -1)
  # The registry's target dir (target-lite/, boards/images): this job builds into target/.
  rm -rf target-lite && ln -s target target-lite
  # A fresh output directory: release-images.py reuses an updater image it finds there (a local lane keeps target/).
  rm -rf target/release-dryrun-lite
  python3 tools/release-images.py --version "$version" --tag "hub-v$version" --commit "$GITHUB_SHA" --boards lite --out target/release-dryrun-lite
  # The manifest against its committed snapshot (stamps normalized; RFC 0001): an unintended change fails here.
  python3 tools/manifest-golden.py --check target/release-dryrun-lite/release-manifest-full.json tools/golden/release-manifest-lite.json
  ls -l target/release-dryrun-lite
}

# zrh-lite-znp on the LilyGO T-Internet-POE's profile, after the lite release dry run: its build
# reuses the lite ESP-IDF build directory, whose sdkconfig then names zrh-tipoe.
step_build_tipoe() {
  (cd firmware/tipoe && ../../tools/ci-retry-download.sh cargo build --release && ../../tools/save-sdkconfig.sh target zrh-tipoe zrh-tipoe)
  ESP_TOOLCHAIN="$ESP_TOOLCHAIN" tools/check-iram-heap-image.sh tipoe
}

# Its stacks, the lite checks (no PSRAM, no TLS, no EZSP, MQTT, remote radio or ZRHP host; the ZNP
# backend), the app within the 2 880 KiB slot, its updater within its 896 KiB slot, the size record;
# then the full flash image for a first install over UART0 (docs/lilygo-t-eth.md): the lite table's
# bootloader (built with the app), the table, the otadata that selects ota_0, its updater, the app;
# padded to 4 MB.
step_check_size_tipoe() {
  od="$(find .embuild/espressif/tools -name xtensa-esp32-elf-objdump -type f | head -1)"
  nm="$(find .embuild/espressif/tools -name xtensa-esp32-elf-nm -type f | head -1)"
  tools="$(dirname "$nm")"
  elf=target/xtensa-esp32-espidf/release/zrh-tipoe
  tools/check-gateway-stacks.sh "$od" "$elf" lite
  for f in json-migration examples; do
    if (cd firmware/tipoe && cargo tree -e features -i hub-app) | grep -q "hub-app feature \"$f\""; then
      echo "$f in firmware/tipoe"; exit 1
    fi
  done
  cfg="$(ls -t target/xtensa-esp32-espidf/release/build/esp-idf-sys-*/out/sdkconfig | head -1)"
  grep -q '^CONFIG_APP_PROJECT_VER="zrh-tipoe-' "$cfg"
  if grep -qx 'CONFIG_SPIRAM=y' "$cfg"; then echo "PSRAM support in zrh-tipoe"; exit 1; fi
  # One core, no RTC memory among the DRAM (docs/iram-heap.md), and the lite settings.
  python3 -c 'import importlib.util,sys; s=importlib.util.spec_from_file_location("r","tools/release-images.py"); m=importlib.util.module_from_spec(s); s.loader.exec_module(m); m.check_lite_sdkconfig(open(sys.argv[1]).read())' "$cfg"
  grep -qx 'CONFIG_MBEDTLS_TLS_DISABLED=y' "$cfg"
  grep -qx 'CONFIG_ESPTOOLPY_FLASHSIZE="4MB"' "$cfg"
  grep -qx 'CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE=y' "$cfg"
  syms=$("$nm" -C "$elf")
  for s in mbedtls_ssl_handshake _dtoa_r _strtod_l esp_mqtt_client_init 'hub_ezsp::' 'hub_mqtt::' 'hub_link::' 'hub_ncp::' 'zigbee_zrhp::'; do
    if grep -q "$s" <<<"$syms"; then echo "$s linked into zrh-tipoe"; exit 1; fi
  done
  grep -q 'hub_znp::' <<<"$syms"
  CHIP=esp32 FLASH_SIZE=4MB FLASH_FREQ=40m MAX_APP_BYTES=2949120 tools/make-app-image.sh release target/zrh-tipoe-app.bin zrh-tipoe
  esptool --chip esp32 image-info target/zrh-tipoe-app.bin | grep -q "App version: zrh-tipoe-[0-9]"
  TARGET_DIR=target-safeboot-tipoe CHIP=esp32 FLASH_SIZE=4MB FLASH_FREQ=40m MAX_APP_BYTES=917504 tools/make-app-image.sh release target/zrh-safeboot-tipoe.bin zrh-safeboot
  tools/check-safeboot-ram.sh target-safeboot-tipoe/xtensa-esp32-espidf/release/zrh-safeboot zrh-safeboot-tipoe
  tools/check-wifi-timer-guard.py "$(find .embuild/espressif/tools -name xtensa-esp32-elf-objdump -type f | head -1)" target-safeboot-tipoe/xtensa-esp32-espidf/release/zrh-safeboot
  mkdir -p target/size
  PATH="$tools:$PATH" NM=xtensa-esp32-elf-nm CPPFILT=xtensa-esp32-elf-c++filt \
    python3 tools/size-report.py --top 60 "$elf" \
      --record target/size/zrh-tipoe.json --image zrh-tipoe --app-bin target/zrh-tipoe-app.bin --slot 2949120 > target/zrh-tipoe-size.txt
  cp "$elf" target/zrh-tipoe.elf
  boot="$(ls -t target/xtensa-esp32-espidf/release/build/esp-idf-sys-*/out/build/bootloader/bootloader.bin | head -1)"
  cp "$boot" target/bootloader-tipoe.bin
  tools/make-partition-table.sh firmware/lite/partitions-safeboot.csv target/partitions-tipoe.bin 4MB
  python3 tools/make-otadata.py --seq 1 --ota-slots 1 -o target/otadata-tipoe.bin
  esptool --chip esp32 merge-bin -o target/zrh-tipoe-full.bin --flash-mode dio --flash-freq 40m --flash-size 4MB --pad-to-size 4MB \
    0x1000 target/bootloader-tipoe.bin 0x8000 target/partitions-tipoe.bin 0xE000 target/otadata-tipoe.bin \
    0x10000 target/zrh-safeboot-tipoe.bin 0xF0000 target/zrh-tipoe-app.bin
  test "$(fsize target/zrh-tipoe-full.bin)" = 4194304
  app=$(fsize target/zrh-tipoe-app.bin) sb=$(fsize target/zrh-safeboot-tipoe.bin)
  {
    echo "### zrh-tipoe (LilyGO T-Internet-POE, not released)"
    echo
    echo "App image $app B ($((2949120 - app)) left in the 2 880 KiB slot); its updater (board-tipoe) $sb B ($((917504 - sb)) left in 896 KiB)."
  } | tee -a "$GITHUB_STEP_SUMMARY"
}

step_side_by_side() {
  app() { fsize "target/$1-app.bin"; }
  # Flash code + rodata of the crates named.
  own() { awk -v o=" $2 " 'BEGIN{n=split(o,a," ");for(i=1;i<=n;i++)w[a[i]]=1} $1=="rust" && ($2 in w) {t+=$3+$4} END {print t+0}' "target/$1-size.txt"; }
  sec() { awk -v s="$2" '$1==s {print $2}' "target/$1-sections.txt"; }
  ram() { echo $(( $(sec "$1" .dram0.data) + $(sec "$1" .dram0.bss) )); }
  row() { echo "| $1 | $2 | $3 | $(( $3 - $2 )) |"; }
  {
    echo "### Lite edition: ZRHP vs ZNP"
    echo
    echo "| Bytes | zrh-lite (ZRHP) | zrh-lite-znp (ZNP) | ZNP - ZRHP |"
    echo "|---|---:|---:|---:|"
    row "App image" "$(app zrh-lite)" "$(app zrh-lite-znp)"
    row "Left in the 2 880 KiB slot" "$((2949120 - $(app zrh-lite)))" "$((2949120 - $(app zrh-lite-znp)))"
    row "Backend host (hub_ncp + zigbee_zrhp / hub_znp), code + rodata" "$(own zrh-lite 'hub_ncp zigbee_zrhp')" "$(own zrh-lite-znp hub_znp)"
    row "hub_app (on its backend), code + rodata" "$(own zrh-lite hub_app)" "$(own zrh-lite-znp hub_app)"
    row "hub_coord, code + rodata" "$(own zrh-lite hub_coord)" "$(own zrh-lite-znp hub_coord)"
    row "Static internal DRAM (.dram0.data + .bss)" "$(ram zrh-lite)" "$(ram zrh-lite-znp)"
    row "IRAM (.iram0.text)" "$(sec zrh-lite .iram0.text)" "$(sec zrh-lite-znp .iram0.text)"
    sb=$(fsize target/zrh-safeboot-lite.bin)
    echo
    echo "Their updater (zrh-safeboot for the classic ESP32): $sb bytes, $((917504 - sb)) left in the 896 KiB factory slot."
  } | tee -a "$GITHUB_STEP_SUMMARY"
  for v in zrh-lite zrh-lite-znp; do
    echo "== $v: size by owner (top 60)"; cat "target/$v-size.txt"
    grep -E "^\.(iram0\.text|dram0\.(data|bss)|flash\.(text|rodata)) " "target/$v-sections.txt"
  done
}

# Last (it builds the ELFs again): the full catalog's code (hub-app catalog-full: bank slots, web tools)
# is left out of the lite images, whose hubdata has neither; the same images with it, side by side.
step_catalog_full_size() {
  zrhp=$(tools/catalog-full-size.sh zrh-lite)
  znp=$(tools/catalog-full-size.sh zrh-lite-znp)
  {
    echo "### The full catalog's code in the lite images (left out: no bank slots, no web tools)"
    echo
    echo "| Image | App image (shipped) | With catalog-full | Difference | .flash.text + .flash.rodata |"
    echo "|---|---:|---:|---:|---:|"
    echo "$zrhp"
    echo "$znp"
  } | tee -a "$GITHUB_STEP_SUMMARY"
}

ci_main "$@"
