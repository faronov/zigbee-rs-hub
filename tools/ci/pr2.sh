#!/usr/bin/env bash
# The CI job `pr2` (.github/workflows/ci.yml): zrh-pr2 and its updater (tbr-hub for the SONOFF ZBBridge-PR2's ESP32-S3, 16 MB, octal PSRAM, on the 16 MB safeboot table).
# ci.yml runs each step (tools/ci/pr2.sh <step>), and so does the local pre-push check (docs/ci.md).
. "$(dirname "$0")/lib.sh"

# tbr-hub with the feature board-pr2 and the 8 MB images' features (octal PSRAM, firmware/hub/sdkconfig.pr2:
# its app version, 16 MB, no core dump writer) into target-pr2/; its updater (firmware/safeboot with
# board-pr2: zrh-pr2- images for 16 MB with octal PSRAM) into target-safeboot-pr2/.
step_build() {
  tools/ci-retry-download.sh tools/build-hub-firmware.sh --layout pr2
}

step_build_updater() {
  tools/ci-retry-download.sh tools/build-hub-firmware.sh --layout safeboot-pr2
}

# The Rust heap is in PSRAM: Rust atomics call ESP-IDF's __atomic_* functions (firmware/hub/.cargo/config.toml).
step_s32c1i() {
  grep -q '"target-feature=-s32c1i"' firmware/hub/.cargo/config.toml
  od="$(find .embuild/espressif/tools -name xtensa-esp32s3-elf-objdump -type f | head -1)"
  elfs=$(python3 tools/release-images.py --list-elfs --boards pr2)
  echo "$elfs"
  test "$(wc -l <<<"$elfs")" -eq 1
  while read -r _ elf; do tools/check-s32c1i.sh "$od" "$elf"; done <<<"$elfs"
}

# The ESP-IDF main task starts the hub (the host store, the ZRHP host core, the app's start); the app
# thread and the HTTP server's task as tbr-hub's (tools/check-hub-stacks.sh).
step_stacks() {
  tools/check-hub-stacks.sh "$(find .embuild/espressif/tools -name xtensa-esp32s3-elf-objdump -type f | head -1)" target-pr2/xtensa-esp32s3-espidf/release/tbr-hub
  tools/check-wifi-timer-guard.py "$(find .embuild/espressif/tools -name xtensa-esp32s3-elf-objdump -type f | head -1)" target-pr2/xtensa-esp32s3-espidf/release/tbr-hub target-safeboot-pr2/xtensa-esp32s3-espidf/release/zrh-safeboot
}

# Octal PSRAM, 16 MB, no core dump writer, app rollback, its app version; the full catalog's bank code, the
# OTA image store, the catalog's TLS download and MQTT linked; the app image (DIO 80 MHz, 16 MB) within the
# 6 MiB app slot and the updater within its 1 984 KiB factory slot (size gates); the partition table.
step_check_size() {
  need_esptool
  cfg="$(ls -t target-pr2/xtensa-esp32s3-espidf/release/build/esp-idf-sys-*/out/sdkconfig | head -1)"
  grep -qx 'CONFIG_APP_PROJECT_VER="zrh-pr2-'"$(sed -n 's/^version = "\(.*\)"$/\1/p' firmware/hub/Cargo.toml | head -1)"'"' "$cfg"
  python3 -c 'import importlib.util,sys; s=importlib.util.spec_from_file_location("r","tools/release-images.py"); m=importlib.util.module_from_spec(s); s.loader.exec_module(m); m.check_pr2_sdkconfig(open(sys.argv[1]).read())' "$cfg"
  nm="$(find .embuild/espressif/tools -name xtensa-esp32s3-elf-nm -type f | head -1)"
  tools="$(dirname "$nm")"
  elf=target-pr2/xtensa-esp32s3-espidf/release/tbr-hub
  syms=$("$nm" -C "$elf")
  for s in 'CatalogStore::activate' 'hub_ota::store::ImageStore' mbedtls_ssl_handshake 'hub_mqtt::' 'hub_ncp::' esp_psram_init; do
    grep -q "$s" <<<"$syms" || { echo "zrh-pr2 has no $s"; exit 1; }
  done
  for s in esp_core_dump_write 'hub_ezsp::'; do
    if grep -q "$s" <<<"$syms"; then echo "$s linked into zrh-pr2"; exit 1; fi
  done
  tools/make-partition-table.sh firmware/hub/partitions-16mb.csv target/partitions-16mb.bin 16MB
  TARGET_DIR=target-pr2 FLASH_SIZE=16MB MAX_APP_BYTES=6291456 tools/make-app-image.sh release target/zrh-pr2-app.bin tbr-hub
  esptool --chip esp32s3 image-info target/zrh-pr2-app.bin | grep -q "App version: zrh-pr2-[0-9]"
  TARGET_DIR=target-safeboot-pr2 FLASH_SIZE=16MB MAX_APP_BYTES=2031616 tools/make-app-image.sh release target/zrh-safeboot-pr2.bin zrh-safeboot
  mkdir -p target/size
  PATH="$tools:$PATH" NM=xtensa-esp32s3-elf-nm CPPFILT=xtensa-esp32s3-elf-c++filt \
    python3 tools/size-report.py --top 60 "$elf" \
      --record target/size/zrh-pr2.json --image zrh-pr2 --app-bin target/zrh-pr2-app.bin --slot 6291456 > target/zrh-pr2-size.txt
  "$tools/xtensa-esp32s3-elf-size" -A "$elf" > target/zrh-pr2-sections.txt
  cp "$elf" target/zrh-pr2.elf
  sec() { awk -v s="$1" '$1==s {print $2}' target/zrh-pr2-sections.txt; }
  app=$(fsize target/zrh-pr2-app.bin) sb=$(fsize target/zrh-safeboot-pr2.bin)
  {
    echo "### zrh-pr2 (SONOFF ZBBridge-PR2)"
    echo
    echo "| Bytes | zrh-pr2 |"
    echo "|---|---:|"
    echo "| App image | $app |"
    echo "| Left in the 6 MiB slot | $((6291456 - app)) |"
    echo "| Static internal DRAM (.dram0.data + .dram0.bss) | $(( $(sec .dram0.data) + $(sec .dram0.bss) )) |"
    echo "| IRAM (.iram0.text) | $(sec .iram0.text) |"
    echo "| Its updater (zrh-safeboot, board-pr2) | $sb ($((2031616 - sb)) left in 1 984 KiB) |"
  } | tee -a "$GITHUB_STEP_SUMMARY"
  echo "== zrh-pr2: size by owner (top 60)"; cat target/zrh-pr2-size.txt
}

# zrh-pr2-matter, the experimental Matter image (feature matter-bridge, firmware/hub/sdkconfig.matter: IPv6;
# test attestation; app version zrh-pr2-matter-<version>): it builds, fits the 6 MiB slot, and its Matter
# thread's deepest path, its recursions bounded (tools/stack-recursion.txt), fits the thread's stack
# (MATTER_STACK, firmware/hub/src/matter.rs); the main task, the app thread and the HTTP server's as zrh-pr2's.
step_matter() {
  tools/ci-retry-download.sh tools/build-hub-firmware.sh --layout pr2-matter
  cfg="$(ls -t target-pr2-matter/xtensa-esp32s3-espidf/release/build/esp-idf-sys-*/out/sdkconfig | head -1)"
  grep -qx 'CONFIG_APP_PROJECT_VER="zrh-pr2-matter-'"$(sed -n 's/^version = "\(.*\)"$/\1/p' firmware/hub/Cargo.toml | head -1)"'"' "$cfg"
  od="$(find .embuild/espressif/tools -name xtensa-esp32s3-elf-objdump -type f | head -1)"
  elf=target-pr2-matter/xtensa-esp32s3-espidf/release/tbr-hub
  matter=$(sed -n 's/^pub const MATTER_STACK: usize = \([0-9]*\) \* 1024;$/\1/p' firmware/hub/src/matter.rs)
  test -n "$matter"
  tools/check-hub-stacks.sh "$od" "$elf" --task "matter=$((matter * 1024)):tbr_hub::matter::matter_thread"
  tools/check-s32c1i.sh "$od" "$elf"
  TARGET_DIR=target-pr2-matter FLASH_SIZE=16MB MAX_APP_BYTES=6291456 tools/make-app-image.sh release target/zrh-pr2-matter-app.bin tbr-hub
  base=$(fsize target/zrh-pr2-app.bin) app=$(fsize target/zrh-pr2-matter-app.bin)
  echo "| zrh-pr2-matter (with the Matter bridge) | $app (+$((app - base)); $((6291456 - app)) left) |" | tee -a "$GITHUB_STEP_SUMMARY"
}

# hub-release.yml's assembly: the full flash image (its own bootloader, the 16 MB table, otadata, its
# updater, the app; padded to 16 MB), the parts, its manifest entry (the web flasher's erase-only install);
# zrh-pr2-matter's app and full image on the same parts, its own board id (update channel), the Matter
# bridge in its ELF only (release-images.py check_matter).
step_release_images() {
  version=$(sed -n 's/^version = "\(.*\)"$/\1/p' firmware/hub/Cargo.toml | head -1)
  # A fresh output directory: release-images.py reuses an updater image it finds there (a local lane keeps target/).
  rm -rf target/release-dryrun-pr2
  python3 tools/release-images.py --version "$version" --tag "hub-v$version" --commit "$GITHUB_SHA" --boards pr2 --pr2-matter --out target/release-dryrun-pr2
  # The manifest against its committed snapshot (stamps normalized; RFC 0001): an unintended change fails here.
  python3 tools/manifest-golden.py --check target/release-dryrun-pr2/release-manifest-full.json tools/golden/release-manifest-pr2.json
  ls -l target/release-dryrun-pr2
  m=target/release-dryrun-pr2/release-manifest-full.json
  jq -e '.boards | length == 2' "$m"
  jq -e --arg v "$version" '.boards[0] | .id == "sonoff-zbbridge-pr2" and .chip == "esp32s3" and .psram == "octal" and .web_install == true and .usb_erase == true and .flash == ["full"] and .files.full.size == 16777216 and .layout == "safeboot-16mb" and .app_version == "zrh-pr2-" + $v and (.features | index("matter-bridge") | not) and (has("edition") | not)' "$m"
  jq -e --arg v "$version" '.boards[0] as $p | .boards[1] | .id == "sonoff-zbbridge-pr2-matter" and .firmware == "zrh-pr2-matter" and .edition == "matter" and .experimental == true and .app_version == "zrh-pr2-matter-" + $v and (.features | index("matter-bridge")) and .files.full.size == 16777216 and .files.app.name != $p.files.app.name and ([.files.bootloader, .files.partition_table, .files.otadata, .files.safeboot] | map(.sha256)) == ([$p.files.bootloader, $p.files.partition_table, $p.files.otadata, $p.files.safeboot] | map(.sha256))' "$m"
}

ci_main "$@"
