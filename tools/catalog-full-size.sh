#!/usr/bin/env bash
# What the full catalog's code (hub-app `catalog-full`: bank slots, their
# upload, download, activation and export, the web tools) would add to an
# image whose `hubdata` has no bank slots and no web tools area, which is
# built without it: the same image built again with the feature (in no
# image), side by side with the shipped one. Run in CI after the image's own
# build, its app image and its artifacts (the second build replaces the ELF).
#   tools/catalog-full-size.sh tbr-hub-4mb-quad|tbr-hub-4mb-octal|zrh-lite|zrh-lite-znp|zrh-zbbp
# Checks that the shipped ELF links none of the full catalog's code and the
# paired one does (the symbols looked for exist), then prints a Markdown
# table row: app image bytes (shipped, with catalog-full, the difference)
# and the difference of .flash.text + .flash.rodata.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
image="${1:?image}"
case "$image" in
  tbr-hub-4mb-quad|tbr-hub-4mb-octal)
    chip=esp32s3 app=tbr-hub crate=firmware/hub
    # tools/build-hub-firmware.sh's 4 MB sdkconfig (its ESP-IDF build is in the target dir already).
    sdk="firmware/bridge/sdkconfig.defaults;firmware/hub/sdkconfig.defaults;firmware/hub/sdkconfig.4mb"
    if [ "$image" = tbr-hub-4mb-octal ]; then
      board=octal target="$root/target-opi" bin=target/tbr-hub-4mb-opi-app.bin
    else
      board=quad target="$root/target" bin=target/tbr-hub-4mb-app.bin
    fi
    # Last, the board fragment (boards/generated/sdkconfig/, RFC 0001).
    export ESP_IDF_SDKCONFIG_DEFAULTS="$sdk;boards/generated/sdkconfig/esp32s3-4mb-dio-80m-$board.defaults"
    # tools/build-hub-firmware.sh's 4 MB features.
    export ZRH_SHORT_CALLS_DEBUG=0
    build=("$root/tools/cargo-4mb.sh" --no-default-features --features zrhp,app,mqtt-lite,log-warn,ota,catalog-full)
    image_env=(FLASH_SIZE=4MB)
    ;;
  zrh-lite|zrh-lite-znp|zrh-zbbp)
    chip=esp32 app="$image" crate="firmware/${image#zrh-}" target="$root/target" bin="target/$image-app.bin"
    build=(cargo build --release --features zrh-gateway/catalog-full)
    image_env=(CHIP=esp32 FLASH_SIZE=4MB FLASH_FREQ=40m)
    if [ "$image" = zrh-zbbp ]; then image_env+=(MIN_REV_FULL=300); fi
    ;;
  *) echo "error: unknown image $image" >&2; exit 2 ;;
esac
nm="$(find .embuild/espressif/tools -name "xtensa-$chip-elf-nm" -type f | head -1)"
size="$(dirname "$nm")/xtensa-$chip-elf-size"
elf="$target/xtensa-$chip-espidf/release/$app"
# Never inlined (`#[inline(never)]`): present exactly when the code is.
full='CatalogService::drop_bank|CatalogStore::activate|WebInstall::begin'
flash() { "$size" -A "$1" | awk '/^\.flash\.(text|rodata) /{s+=$2} END{print s}'; }
if "$nm" -C "$elf" | grep -E "$full" >&2; then
  echo "error: the full catalog's code in the shipped $image" >&2
  exit 1
fi
shipped=$(wc -c < "$bin" | tr -d ' ') shipped_flash=$(flash "$elf")
(cd "$crate" && CARGO_TARGET_DIR="$target" "$root/tools/ci-retry-download.sh" "${build[@]}") >&2
if ! "$nm" -C "$elf" | grep -qE "$full"; then
  echo "error: $image with catalog-full: none of $full found (the check above would pass anything)" >&2
  exit 1
fi
env "${image_env[@]}" TARGET_DIR="$target" tools/make-app-image.sh release "target/$image-catalog-full.bin" "$app" > /dev/null
paired=$(wc -c < "target/$image-catalog-full.bin" | tr -d ' ') paired_flash=$(flash "$elf")
echo "| $image | $shipped | $paired | $((paired - shipped)) | $((paired_flash - shipped_flash)) |"
