#!/usr/bin/env bash
# Convert a firmware ELF into an ESP app image. Same elf2image arguments as
# the ESP-IDF build.
#   tools/make-app-image.sh [profile] [out.bin] [app]   (app: tbr-bridge | tbr-hub | zrh-safeboot | zrh-donglem | zrh-s31hub | zrh-c5hub)
# CHIP (default esp32s3; esp32 for zrh-donglem; esp32s31 for zrh-s31hub;
# esp32c5 for zrh-c5hub)
# selects the target and the ELF directory; ESPTOOL the esptool command
# (default `esptool`). FLASH_SIZE (default 4MB) and FLASH_FREQ (default
# 80m; 40m for the Dongle-M, as its stock bootloader) go into the image
# header, with
# the chip revision range: MIN_REV_FULL (default 0; 300 for the Dongle-M,
# CONFIG_ESP32_REV_MIN_3) up to ESP-IDF's default maximum (S3 v0.99, ESP32
# v3.99). With MAX_APP_BYTES set, fail if the image is larger (app slots:
# 4 MiB = 4194304 on the 8 MB safeboot layout, 2 944 KiB = 3014656 on the
# 4 MB one, the updater's 832 KiB = 851968 there; 6 MiB = 6291456 on the
# Dongle-M's stock table).
# TARGET_DIR (default target/) selects the cargo target directory, e.g.
# target-opi for the octal PSRAM build.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
profile="${1:-release}"
app="${3:-tbr-bridge}"
chip="${CHIP:-esp32s3}"
triple="xtensa-$chip-espidf"
case "$chip" in
  esp32s3) max_rev=99 ;;
  esp32) max_rev=399 ;;
  # The ESP32-S31 (firmware/s31hub, its own workspace): ESP-IDF 6.1.1's
  # CONFIG_ESP32S31_REV_MAX_FULL 99; ESPTOOL an esptool that knows the chip
  # (that ESP-IDF's Python environment's).
  esp32s31) max_rev=99 triple=riscv32imafc-esp-espidf ;;
  # The ESP32-C5 spike (firmware/c5hub, its own workspace): ESP-IDF 6.1.1's
  # CONFIG_ESP32C5_REV_MIN_FULL 100 (v1.0) and REV_MAX_FULL 199.
  esp32c5) max_rev=199 min_rev=100 triple=riscv32imac-esp-espidf ;;
  *) echo "error: CHIP must be esp32s3, esp32, esp32s31 or esp32c5" >&2; exit 1 ;;
esac
elf="${TARGET_DIR:-$root/target}/$triple/$profile/$app"
out="${2:-$root/target/$app-app.bin}"
${ESPTOOL:-esptool} --chip "$chip" elf2image --flash-mode dio --flash-freq "${FLASH_FREQ:-80m}" --flash-size "${FLASH_SIZE:-4MB}" \
  --elf-sha256-offset 0xb0 --min-rev-full "${MIN_REV_FULL:-${min_rev:-0}}" --max-rev-full "$max_rev" -o "$out" "$elf"
${ESPTOOL:-esptool} --chip "$chip" image-info "$out" | sed -n '1,40p'
shasum -a 256 "$out"
size=$(wc -c < "$out" | tr -d ' ')
echo "$app image: $size bytes"
if [ -n "${MAX_APP_BYTES:-}" ] && [ "$size" -gt "$MAX_APP_BYTES" ]; then
  echo "error: $app image $size B exceeds the $MAX_APP_BYTES B app slot" >&2
  exit 1
fi
