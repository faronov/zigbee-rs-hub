#!/usr/bin/env bash
# The CI job `firmware` (.github/workflows/ci.yml): tbr-bridge + tbr-hub firmware (ESP32-S3, esp-idf-svc).
# ci.yml runs each step (tools/ci/firmware.sh <step>), and so does the local pre-push check (docs/ci.md).
. "$(dirname "$0")/lib.sh"

# tools/ci-retry-download.sh: a build that failed on a download (not on the code) runs again.
step_build_tbr_bridge() {
  cd firmware/bridge
  ../../tools/ci-retry-download.sh cargo build --release
  ../../tools/save-sdkconfig.sh target tbr-bridge tbr-bridge
}

step_build_hub_zrhp_core() {
  cd firmware/hub
  ../../tools/ci-retry-download.sh cargo build --release --no-default-features --features zrhp
}

step_build_hub_mqtt() {
  cd firmware/hub
  ../../tools/ci-retry-download.sh cargo build --release --no-default-features --features zrhp,app,mqtt
}

step_build_hub_ezsp() {
  cd firmware/hub
  ../../tools/ci-retry-download.sh cargo build --release --features ezsp
}

step_s32c1i_flag() {
  default=$(rustc +"$ESP_TOOLCHAIN" --print cfg --target xtensa-esp32s3-espidf)
  flagged=$(rustc +"$ESP_TOOLCHAIN" --print cfg --target xtensa-esp32s3-espidf -C target-feature=-s32c1i 2>/dev/null)
  grep -qx 'target_feature="s32c1i"' <<<"$default"
  if grep -qx 'target_feature="s32c1i"' <<<"$flagged"; then echo "-s32c1i did not remove the feature"; exit 1; fi
  grep -q '"target-feature=-s32c1i"' firmware/hub/.cargo/config.toml
}

# ZRH_SAVE_OWNERS: each 8 MB build's symbol owners next to its stashed ELF (target-8mb[-opi]/owners.json),
# before the 4 MB build rebuilds ESP-IDF in the same target dir (size records below).
step_build_images() {
  export ZRH_SAVE_OWNERS="1"
  tools/ci-retry-download.sh tools/build-hub-firmware.sh
}

# The 4 MB images' short calls (docs/short-calls.md): the comparison sees every kind of change, and it was made
# with these very ELFs (tools/short-calls-ldproxy links them and ends the build on a difference).
step_short_calls() {
  as="$(find .embuild/espressif/tools -name xtensa-esp32s3-elf-as -type f | head -1)"
  SHORT_CALLS_TOOLS="$PWD/${as%as}" python3 -m unittest tools/test_short_calls.py
  for t in target target-opi; do
    tools/short_calls.py show "$t/xtensa-esp32s3-espidf/release/tbr-hub" | tee -a "${GITHUB_STEP_SUMMARY:-/dev/null}"
  done
}

step_build_4mb_remote_radio() {
  # target/ holds the 4 MB quad build: the same sdkconfig (firmware/hub/sdkconfig.4mb)
  # needs no ESP-IDF rebuild. The 4 MB ELF goes back for the steps below.
  elf=target/xtensa-esp32s3-espidf/release/tbr-hub
  cp "$elf" target/tbr-hub-4mb.elf
  # tbr-hub's defaults but the full catalog (catalog-full, measured below on its own).
  (cd firmware/hub && ZRH_SHORT_CALLS_DEBUG=0 ESP_IDF_SDKCONFIG_DEFAULTS="firmware/bridge/sdkconfig.defaults;firmware/hub/sdkconfig.defaults;firmware/hub/sdkconfig.4mb;boards/generated/sdkconfig/esp32s3-4mb-dio-80m-quad.defaults" \
    ../../tools/ci-retry-download.sh ../../tools/cargo-4mb.sh --no-default-features --features zrhp,app,remote-radio,health-extras,mqtt-lite,log-warn,ota)
  mkdir -p target-4mb-rr/xtensa-esp32s3-espidf/release
  cp "$elf" target-4mb-rr/xtensa-esp32s3-espidf/release/
  cp target/tbr-hub-4mb.elf "$elf"
  ccache_stats
}

step_s32c1i() {
  od="$(find .embuild/espressif/tools -name xtensa-esp32s3-elf-objdump -type f | head -1)"
  elfs=$(python3 tools/release-images.py --list-elfs --boards tbr)
  echo "$elfs"
  test "$(wc -l <<<"$elfs")" -ge 4
  while read -r _ elf; do
    echo "$elf:"; tools/check-s32c1i.sh "$od" "$elf"
  done <<<"$elfs"
}

# The same application thread as the gateways' (hub_app::app::app_thread), 32 KiB here (firmware/hub).
step_stacks() {
  od="$(find .embuild/espressif/tools -name xtensa-esp32s3-elf-objdump -type f | head -1)"
  while read -r _ elf; do
    echo "::group::$elf"; tools/check-hub-stacks.sh "$od" "$elf"; tools/check-wifi-timer-guard.py "$od" "$elf"; echo "::endgroup::"
  done < <(python3 tools/release-images.py --list-elfs --boards tbr)
  # Its updater (zrh-safeboot, Wi-Fi too).
  tools/check-wifi-timer-guard.py "$od" target-safeboot/xtensa-esp32s3-espidf/release/zrh-safeboot
}

step_s32c1i_positive_control() {
  cargo +"$ESP_TOOLCHAIN" rustc -q --release -Zbuild-std=core --target xtensa-esp32s3-none-elf --manifest-path tools/s32c1i-control/Cargo.toml --target-dir target/s32c1i-control -- --emit=obj -Zfunction-sections=no
  od="$(find .embuild/espressif/tools -name xtensa-esp32s3-elf-objdump -type f | head -1)"
  out=$(tools/check-s32c1i.sh "$od" target/s32c1i-control/xtensa-esp32s3-none-elf/release/deps/s32c1i_control-*.o) && rc=0 || rc=$?
  echo "$out"
  # Fails, and finds every one of the control's six atomics.
  test "$rc" -eq 1
  test "$(grep -c '^S32C1I compare-and-set in Rust' <<<"$out")" -eq 6
}

step_app_images() {
  need_esptool
  tools/make-app-image.sh release target/tbr-bridge-app.bin tbr-bridge
  TARGET_DIR=target-8mb FLASH_SIZE=8MB MAX_APP_BYTES=4194304 tools/make-app-image.sh release target/tbr-hub-8mb-app.bin tbr-hub
  TARGET_DIR=target-8mb-opi FLASH_SIZE=8MB MAX_APP_BYTES=4194304 tools/make-app-image.sh release target/tbr-hub-8mb-opi-app.bin tbr-hub
  FLASH_SIZE=4MB MAX_APP_BYTES=3014656 tools/make-app-image.sh release target/tbr-hub-4mb-app.bin tbr-hub
  TARGET_DIR=target-opi FLASH_SIZE=4MB MAX_APP_BYTES=3014656 tools/make-app-image.sh release target/tbr-hub-4mb-opi-app.bin tbr-hub
  # The 4 MB hub images: 32 KiB of the slot stay free.
  for i in tbr-hub-4mb tbr-hub-4mb-opi; do
    app=$(wc -c < "target/$i-app.bin")
    if [ $((3014656 - app)) -lt 32768 ]; then echo "$i: $app B leaves less than 32 KiB of the 2 944 KiB slot"; exit 1; fi
  done
  TARGET_DIR=target-safeboot FLASH_SIZE=4MB MAX_APP_BYTES=851968 tools/make-app-image.sh release target/zrh-safeboot-4mb.bin zrh-safeboot
  # What the remote radio (feature remote-radio) would add to the 4 MB image.
  TARGET_DIR=target-4mb-rr FLASH_SIZE=4MB tools/make-app-image.sh release target/tbr-hub-4mb-rr.bin tbr-hub
  # No ESP-IDF error name table in the 4 MB images (firmware/hub/sdkconfig.4mb), the names in the 8 MB ones;
  # every image wraps esp_err_to_name (zrh-espapp errname: a code without a name as hex).
  for c in tbr-hub-4mb tbr-hub-4mb-opi; do grep -qx '# CONFIG_ESP_ERR_TO_NAME_LOOKUP is not set' "target/sdkconfig/$c.sdkconfig"; done
  for c in tbr-hub-8mb tbr-hub-8mb-opi; do grep -qx 'CONFIG_ESP_ERR_TO_NAME_LOOKUP=y' "target/sdkconfig/$c.sdkconfig"; done
  nm="$(find .embuild/espressif/tools -name xtensa-esp32s3-elf-nm -type f | head -1)"
  for d in target target-opi target-8mb target-8mb-opi; do
    "$nm" "$d/xtensa-esp32s3-espidf/release/tbr-hub" | grep -q ' T __wrap_esp_err_to_name$' || { echo "$d: esp_err_to_name not wrapped"; exit 1; }
  done
  # Crypto only TLS uses: not in the 4 MB images (firmware/hub/sdkconfig.4mb), which keep WPA2's and WPA3's;
  # in the 8 MB ones and the updater, whose servers' certificates need P-384 and SHA-384.
  for d in target target-opi; do
    syms=$("$nm" "$d/xtensa-esp32s3-espidf/release/tbr-hub")
    for s in mbedtls_ssl_ mbedtls_x509_ ecp_mod_p384 mbedtls_sha512_ mbedtls_gcm_ esp_aes_gcm_ mbedtls_aria_ ip4_frag; do
      if grep -q " [Tt] $s" <<<"$syms"; then echo "$d: $s in the 4 MB image"; exit 1; fi
    done
    for s in sae_derive_pwe_from_pt_ecc sae_process_commit wpa3_build_sae_msg ecp_mod_p256 ccmp_decrypt omac1_aes_128 mbedtls_sha1_starts mbedtls_sha256_starts; do
      grep -q " [Tt] $s\$" <<<"$syms" || { echo "$d: no $s in the 4 MB image"; exit 1; }
    done
  done
  for e in target-8mb/xtensa-esp32s3-espidf/release/tbr-hub target-8mb-opi/xtensa-esp32s3-espidf/release/tbr-hub target-safeboot/xtensa-esp32s3-espidf/release/zrh-safeboot; do
    syms=$("$nm" "$e")
    for s in mbedtls_ssl_handshake ecp_mod_p384 mbedtls_sha512_starts esp_aes_gcm_starts; do
      grep -q " [Tt] $s\$" <<<"$syms" || { echo "$e: no $s"; exit 1; }
    done
  done
  on=$(fsize target/tbr-hub-4mb-rr.bin) off=$(fsize target/tbr-hub-4mb-app.bin) sb=$(fsize target/zrh-safeboot-4mb.bin)
  echo "tbr-hub 4 MB image: $off bytes of 3014656 ($((3014656 - off)) free), $on with the remote radio (+$((on - off)) bytes)"
  echo "zrh-safeboot: $sb bytes of 851968 ($((851968 - sb)) free)"
}

# Owners of C symbols: the 4 MB images' from their ESP-IDF build (target[-opi]/, built last), the 8 MB images'
# from the owners saved from their own build (target-8mb[-opi]/owners.json): the 4 MB sdkconfig leaves out
# components the 8 MB images link (esp-mqtt, the core dump writer, ...).
step_size_records() {
  nm="$(find .embuild/espressif/tools -name xtensa-esp32s3-elf-nm -type f | head -1)"
  mkdir -p target/size
  rec() {  # image, target dir, slot, owners (an ESP-IDF build dir or a saved owners file), more options
    local image=$1 dir=$2 slot=$3 owners=$4
    test -e "$owners"
    echo "::group::$image"
    PATH="$(dirname "$nm"):$PATH" python3 tools/size-report.py --top 60 "$dir/xtensa-esp32s3-espidf/release/tbr-hub" "$owners" \
      --record "target/size/$image.json" --image "$image" --app-bin "target/$image-app.bin" --slot "$slot" "${@:5}"
    echo "::endgroup::"
  }
  idf() { ls -td "$1"/xtensa-esp32s3-espidf/release/build/esp-idf-sys-*/out/build | head -1; }
  # The same images without short calls: what a release with ZRH_SHORT_CALLS=0 would be.
  for t in target target-opi; do
    elf=xtensa-esp32s3-espidf/release/tbr-hub
    tools/short_calls.py long "$t/$elf" "$t/long-calls/$elf"
    TARGET_DIR="$t/long-calls" FLASH_SIZE=4MB tools/make-app-image.sh release "$t/long-calls/app.bin" tbr-hub > /dev/null
  done
  # 32 KiB stay free (app-images above fails otherwise); below 48 KiB the size summary warns.
  rec tbr-hub-4mb target 3014656 "$(idf target)" --reserve 32768 --warn-below 49152 --long-calls-bin target/long-calls/app.bin
  rec tbr-hub-4mb-opi target-opi 3014656 "$(idf target-opi)" --reserve 32768 --warn-below 49152 --long-calls-bin target-opi/long-calls/app.bin
  rec tbr-hub-8mb target-8mb 4194304 target-8mb/owners.json
  rec tbr-hub-8mb-opi target-8mb-opi 4194304 target-8mb-opi/owners.json
}

step_partition_tables() {
  tools/make-partition-table.sh firmware/hub/partitions-8mb.csv target/partitions-8mb.bin 8MB
  tools/make-partition-table.sh firmware/hub/partitions-4mb.csv target/partitions-4mb.bin 4MB
}

step_release_images() {
  version=$(sed -n 's/^version = "\(.*\)"$/\1/p' firmware/hub/Cargo.toml | head -1)
  # A fresh output directory: release-images.py reuses an updater image it finds there (a local lane keeps target/).
  rm -rf target/release-dryrun
  python3 tools/release-images.py --version "$version" --tag "hub-v$version" --commit "$GITHUB_SHA" --boards tbr --out target/release-dryrun
  # The manifest against its committed snapshot (stamps normalized; RFC 0001): an unintended change fails here.
  python3 tools/manifest-golden.py --check target/release-dryrun/release-manifest-full.json tools/golden/release-manifest-tbr.json
}

# Last (it builds the 4 MB ELFs again): the full catalog's code (hub-app catalog-full: bank slots, web
# tools) is left out of the 4 MB images, whose hubdata has neither; the same images with it, side by side.
step_catalog_full_size() {
  quad=$(tools/catalog-full-size.sh tbr-hub-4mb-quad)
  octal=$(tools/catalog-full-size.sh tbr-hub-4mb-octal)
  {
    echo "### The full catalog's code in the 4 MB S3 images (left out: no bank slots, no web tools)"
    echo
    echo "| Image | App image (shipped) | With catalog-full | Difference | .flash.text + .flash.rodata |"
    echo "|---|---:|---:|---:|---:|"
    echo "$quad"
    echo "$octal"
  } | tee -a "$GITHUB_STEP_SUMMARY"
}

ci_main "$@"
