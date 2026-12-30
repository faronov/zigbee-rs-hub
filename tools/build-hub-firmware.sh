#!/usr/bin/env bash
# Builds tbr-hub for every image (CI and hub-release.yml): the 8 MB
# images with MQTT, the advanced console, the Zigbee device OTA server
# with its image store, the catalog's own download (TLS) and the reader of
# 0.4.x's JSON device records (`json-migration`), the 4 MB images
# (docs/safeboot.md: no TLS, no remote radio, Rust logs up to Warn:
# `log-warn`) with the MQTT bridge's own client (`mqtt-lite`) and the Zigbee
# device OTA server for streamed images (`ota`), without the console and
# without the JSON reader (a 0.4.x board's data kept with s3_relayout.py
# starts 0.5.0's app first),
# and, once firmware/hub has the feature `dev`, the 8 MB developer edition
# ("devtools": the 8 MB image with `dev`), each for quad and octal PSRAM;
# then the updater
# (firmware/safeboot, one image for both: no PSRAM) in target-safeboot;
# `--layout safeboot-lite` (not in `all`) builds the updater for the lite
# edition's classic ESP32 there too (xtensa-esp32-espidf: the HMG-01 Plus's);
# `--layout safeboot-zbbp` the Zigbee Bridge Pro's (feature board-zbbp),
# kept as target-safeboot-zbbp/xtensa-esp32-espidf/release/zrh-safeboot,
# `--layout safeboot-gw90` the AVATTO GW90-TI's (feature board-gw90), kept
# as target-safeboot-gw90/xtensa-esp32-espidf/release/zrh-safeboot,
# `--layout safeboot-gw03` the eWeLink ZB-GW03's (feature board-gw03), kept
# as target-safeboot-gw03/xtensa-esp32-espidf/release/zrh-safeboot,
# `--layout safeboot-teth` the LilyGO T-ETH-Lite ESP32's (feature
# board-teth), kept as target-safeboot-teth/xtensa-esp32-espidf/release/zrh-safeboot,
# `--layout safeboot-tipoe` the LilyGO T-Internet-POE's (feature board-tipoe),
# kept as target-safeboot-tipoe/xtensa-esp32-espidf/release/zrh-safeboot
# (build them before safeboot-lite: all of them leave their ELF in target-safeboot).
# `--layout pr2` (not in `all`) builds `zrh-pr2` for the SONOFF ZBBridge-PR2
# (tbr-hub with the feature board-pr2 and the 8 MB images' features, octal
# PSRAM and 16 MB from its board fragment, firmware/hub/sdkconfig.pr2: its
# app version, no core dump writer) into target-pr2/, `--layout safeboot-pr2` its updater (feature
# board-pr2) into target-safeboot-pr2/ (its own target dir: the Thread BR
# board's updater stays in target-safeboot/). `--layout pr2-matter` (not in
# `all`) builds `zrh-pr2-matter`, the same with the Matter bridge (feature
# matter-bridge, firmware/hub/sdkconfig.matter: IPv6, its app version), into
# target-pr2-matter/: the PR2's experimental Matter image (test
# certificates), released with zrh-pr2's updater. `--layout
# safeboot-s3mg21` (not in `all`) builds the Egony S3-MG21's updater
# (feature board-s3mg21, firmware/safeboot/sdkconfig.s3mg21: its console on
# UART0) into target-safeboot-s3mg21/ (its app, zrh-s3-mg21, is a crate
# build: firmware/s3mg21). `--layout safeboot-s3mg21-usj` (not in `all`)
# builds its updater for the V5LAN rev1.1S (feature board-s3mg21-usj: no
# CH340C, the console on USB-Serial-JTAG as the other S3 updaters') into
# target-safeboot-s3mg21-usj/ (its app, zrh-s3-mg21-usj: firmware/s3mg21-usj).
# `--layout safeboot-mp10` (not in `all`) builds the
# SONOFF Dongle-MP10's updater (feature board-mp10: its CH390 Ethernet from
# firmware/ch390, the console on USB-Serial-JTAG as the other S3 updaters')
# into target-safeboot-mp10/ (its app, zrh-mp10, is a crate build:
# firmware/mp10).
# One cargo target dir per PSRAM mode; the 8 MB
# ELFs are kept as target-8mb[-devtools][-opi]/xtensa-esp32s3-espidf/release/tbr-hub,
# where make-app-image.sh (TARGET_DIR) and release-images.py read them; the
# latter checks the features, PSRAM mode and core dump writer marked in
# every image. The 4 MB images add firmware/hub/sdkconfig.4mb (their table
# has no `coredump` partition: no core dump writer), so ESP-IDF is built
# twice per target dir: for the 8 MB images, then again (in place, the
# Rust crates that do not use it kept) for the 4 MB ones. Their Rust code gets
# short calls (tools/cargo-4mb.sh, docs/short-calls.md; ZRH_SHORT_CALLS=0: not).
#   tools/build-hub-firmware.sh [--layout all|4mb|8mb|devtools|safeboot|safeboot-lite|safeboot-zbbp|safeboot-gw90|safeboot-gw03|safeboot-teth|safeboot-tipoe|pr2|pr2-matter|safeboot-pr2|safeboot-s3mg21|safeboot-s3mg21-usj|safeboot-mp10] [--psram all|quad|octal] [cargo args]
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
layout=all
psram_mode=all
cargo_args=()
while [ "$#" -gt 0 ]; do
  case "$1" in
    --layout|--psram)
      if [ "$#" -lt 2 ]; then
        echo "error: $1 requires a value" >&2
        exit 2
      fi
      if [ "$1" = --layout ]; then layout="$2"; else psram_mode="$2"; fi
      shift 2
      ;;
    --help)
      echo "usage: $0 [--layout all|4mb|8mb|devtools|safeboot|safeboot-lite|safeboot-zbbp|safeboot-gw90|safeboot-gw03|safeboot-teth|safeboot-tipoe|pr2|pr2-matter|safeboot-pr2|safeboot-s3mg21|safeboot-s3mg21-usj|safeboot-mp10] [--psram all|quad|octal] [cargo args]"
      exit 0
      ;;
    --) shift; cargo_args+=("$@"); break ;;
    *) cargo_args+=("$1"); shift ;;
  esac
done
case "$layout" in all|4mb|8mb|devtools|safeboot|safeboot-lite|safeboot-zbbp|safeboot-gw90|safeboot-gw03|safeboot-teth|safeboot-tipoe|pr2|pr2-matter|safeboot-pr2|safeboot-s3mg21|safeboot-s3mg21-usj|safeboot-mp10) ;; *) echo "error: unknown layout: $layout" >&2; exit 2 ;; esac
case "$psram_mode" in all|quad|octal) ;; *) echo "error: unknown PSRAM mode: $psram_mode" >&2; exit 2 ;; esac
cd "$root/firmware/hub"
elf=xtensa-esp32s3-espidf/release/tbr-hub
# The developer edition exists once tbr-hub has the feature (release-images.py asks the same).
devtools=false
if grep -Eq '^dev[[:space:]]*=' Cargo.toml 2>/dev/null; then devtools=true; fi
if [ "$layout" = devtools ] && [ "$devtools" = false ]; then
  echo "error: firmware/hub has no feature dev (the developer edition)" >&2
  exit 2
fi
stash() {  # target dir to copy the ELF into
  mkdir -p "$1/$(dirname "$elf")"
  cp "$target/$elf" "$1/$elf"
}
# ZRH_SAVE_OWNERS=1 (CI's size records): the symbol owners of the ESP-IDF build just
# done (tools/size-report.py --save-owners) as STASH/owners.json, next to the stashed
# ELF: the 4 MB build below rebuilds ESP-IDF in the same target dir.
save_owners() {  # stash dir
  [ "${ZRH_SAVE_OWNERS:-}" = 1 ] || return 0
  local build nm
  build="$(ls -td "$target"/xtensa-esp32s3-espidf/release/build/esp-idf-sys-*/out/build | head -1)"
  nm="$(find "$root/.embuild/espressif/tools" -name xtensa-esp32s3-elf-nm -type f | head -1)"
  PATH="$(dirname "$nm"):$PATH" python3 "$root/tools/size-report.py" --save-owners "$1/owners.json" "$build"
}
# The effective sdkconfig of the build just done, as target/sdkconfig/NAME.sdkconfig
# (tools/firmware-artifact-diff.py compares them between CI runs).
save_sdkconfig() {  # target dir, app-version prefix, name
  "$root/tools/save-sdkconfig.sh" "$1" "$2" "$3"
}
for psram in quad octal; do
  if [ "$psram_mode" != all ] && [ "$psram_mode" != "$psram" ]; then continue; fi
  case "$layout" in safeboot-lite|safeboot-zbbp|safeboot-gw90|safeboot-gw03|safeboot-teth|safeboot-tipoe|pr2|pr2-matter|safeboot-pr2|safeboot-s3mg21|safeboot-s3mg21-usj|safeboot-mp10) break ;; esac
  # The board fragment (flash and PSRAM settings, boards/generated/sdkconfig/ from the
  # Thread BR board's variants: RFC 0001) comes last; the quad 8 MB list is Cargo.toml's.
  sdk="firmware/bridge/sdkconfig.defaults;firmware/hub/sdkconfig.defaults"
  board="boards/generated/sdkconfig/esp32s3-4mb-dio-80m-$psram.defaults"
  if [ "$psram" = octal ]; then
    export ESP_IDF_SDKCONFIG_DEFAULTS="$sdk;$board"
    target="$root/target-opi" stash="$root/target-8mb-opi" devstash="$root/target-8mb-devtools-opi" suffix=-opi
  else
    unset ESP_IDF_SDKCONFIG_DEFAULTS
    target="$root/target" stash="$root/target-8mb" devstash="$root/target-8mb-devtools" suffix=
  fi
  if [ "$layout" = all ] || [ "$layout" = 8mb ]; then
    CARGO_TARGET_DIR="$target" cargo build --release --features mqtt,advanced,ota-store,json-migration,catalog-fetch ${cargo_args[@]+"${cargo_args[@]}"}
    stash "$stash"
    save_owners "$stash"
    save_sdkconfig "$target" tbr-hub "tbr-hub-8mb$suffix"
  fi
  if [ "$devtools" = true ] && { [ "$layout" = all ] || [ "$layout" = devtools ]; }; then
    CARGO_TARGET_DIR="$target" cargo build --release --features mqtt,dev,ota-store,json-migration,catalog-fetch ${cargo_args[@]+"${cargo_args[@]}"}
    stash "$devstash"
    save_sdkconfig "$target" tbr-hub "tbr-hub-8mb-devtools$suffix"
  fi
  # Last, so that target[-opi] holds the 4 MB ELF (and the ESP-IDF build of
  # its sdkconfig).
  if [ "$layout" = all ] || [ "$layout" = 4mb ]; then
    ESP_IDF_SDKCONFIG_DEFAULTS="$sdk;firmware/hub/sdkconfig.4mb;$board" CARGO_TARGET_DIR="$target" \
      "$root/tools/cargo-4mb.sh" --no-default-features --features zrhp,app,mqtt-lite,log-warn,ota ${cargo_args[@]+"${cargo_args[@]}"}
    save_sdkconfig "$target" tbr-hub "tbr-hub-4mb$suffix"
  fi
done
# The updater: its own sdkconfig (firmware/safeboot/sdkconfig.defaults) and target dir.
if [ "$layout" = all ] || [ "$layout" = safeboot ]; then
  cd "$root/firmware/safeboot"
  env -u ESP_IDF_SDKCONFIG_DEFAULTS CARGO_TARGET_DIR="$root/target-safeboot" cargo build --release ${cargo_args[@]+"${cargo_args[@]}"}
  save_sdkconfig "$root/target-safeboot" zrh-safeboot zrh-safeboot
fi
if [ "$layout" = safeboot-lite ]; then
  cd "$root/firmware/safeboot"
  env -u ESP_IDF_SDKCONFIG_DEFAULTS MCU=esp32 CARGO_TARGET_DIR="$root/target-safeboot" cargo build --release --target xtensa-esp32-espidf ${cargo_args[@]+"${cargo_args[@]}"}
  save_sdkconfig "$root/target-safeboot" zrh-safeboot zrh-safeboot-lite
fi
if [ "$layout" = safeboot-zbbp ]; then
  cd "$root/firmware/safeboot"
  env -u ESP_IDF_SDKCONFIG_DEFAULTS MCU=esp32 CARGO_TARGET_DIR="$root/target-safeboot" cargo build --release --target xtensa-esp32-espidf --features board-zbbp ${cargo_args[@]+"${cargo_args[@]}"}
  target="$root/target-safeboot" elf=xtensa-esp32-espidf/release/zrh-safeboot
  stash "$root/target-safeboot-zbbp"
  save_sdkconfig "$root/target-safeboot" zrh-safeboot zrh-safeboot-zbbp
fi
if [ "$layout" = safeboot-gw90 ]; then
  cd "$root/firmware/safeboot"
  env -u ESP_IDF_SDKCONFIG_DEFAULTS MCU=esp32 CARGO_TARGET_DIR="$root/target-safeboot" cargo build --release --target xtensa-esp32-espidf --features board-gw90 ${cargo_args[@]+"${cargo_args[@]}"}
  target="$root/target-safeboot" elf=xtensa-esp32-espidf/release/zrh-safeboot
  stash "$root/target-safeboot-gw90"
  save_sdkconfig "$root/target-safeboot" zrh-safeboot zrh-safeboot-gw90
fi
if [ "$layout" = safeboot-teth ]; then
  cd "$root/firmware/safeboot"
  env -u ESP_IDF_SDKCONFIG_DEFAULTS MCU=esp32 CARGO_TARGET_DIR="$root/target-safeboot" cargo build --release --target xtensa-esp32-espidf --features board-teth ${cargo_args[@]+"${cargo_args[@]}"}
  target="$root/target-safeboot" elf=xtensa-esp32-espidf/release/zrh-safeboot
  stash "$root/target-safeboot-teth"
  save_sdkconfig "$root/target-safeboot" zrh-safeboot zrh-safeboot-teth
fi
if [ "$layout" = safeboot-tipoe ]; then
  cd "$root/firmware/safeboot"
  env -u ESP_IDF_SDKCONFIG_DEFAULTS MCU=esp32 CARGO_TARGET_DIR="$root/target-safeboot" cargo build --release --target xtensa-esp32-espidf --features board-tipoe ${cargo_args[@]+"${cargo_args[@]}"}
  target="$root/target-safeboot" elf=xtensa-esp32-espidf/release/zrh-safeboot
  stash "$root/target-safeboot-tipoe"
  save_sdkconfig "$root/target-safeboot" zrh-safeboot zrh-safeboot-tipoe
fi
if [ "$layout" = safeboot-gw03 ]; then
  cd "$root/firmware/safeboot"
  env -u ESP_IDF_SDKCONFIG_DEFAULTS MCU=esp32 CARGO_TARGET_DIR="$root/target-safeboot" cargo build --release --target xtensa-esp32-espidf --features board-gw03 ${cargo_args[@]+"${cargo_args[@]}"}
  target="$root/target-safeboot" elf=xtensa-esp32-espidf/release/zrh-safeboot
  stash "$root/target-safeboot-gw03"
  save_sdkconfig "$root/target-safeboot" zrh-safeboot zrh-safeboot-gw03
fi
if [ "$layout" = pr2 ]; then
  if [ "$psram_mode" = quad ]; then
    echo "error: the ZBBridge-PR2 has octal PSRAM" >&2
    exit 2
  fi
  ESP_IDF_SDKCONFIG_DEFAULTS="firmware/bridge/sdkconfig.defaults;firmware/hub/sdkconfig.defaults;firmware/hub/sdkconfig.pr2;boards/generated/sdkconfig/esp32s3-16mb-dio-80m-octal.defaults" \
    CARGO_TARGET_DIR="$root/target-pr2" cargo build --release --features board-pr2,mqtt,advanced,ota-store,catalog-fetch ${cargo_args[@]+"${cargo_args[@]}"}
  save_sdkconfig "$root/target-pr2" zrh-pr2 zrh-pr2
fi
if [ "$layout" = pr2-matter ]; then
  # rs-matter puts its build time into the image (Matter's "last known good" time, seconds since 2000): with
  # SOURCE_DATE_EPOCH, as in a release, that time, so that the same commit gives the same bytes.
  if [ -n "${SOURCE_DATE_EPOCH:-}" ]; then
    export RS_MATTER_BUILD_MATTER_SECS="${RS_MATTER_BUILD_MATTER_SECS:-$((SOURCE_DATE_EPOCH - 946684800))}"
  fi
  ESP_IDF_SDKCONFIG_DEFAULTS="firmware/bridge/sdkconfig.defaults;firmware/hub/sdkconfig.defaults;firmware/hub/sdkconfig.pr2;firmware/hub/sdkconfig.matter;boards/generated/sdkconfig/esp32s3-16mb-dio-80m-octal.defaults" \
    CARGO_TARGET_DIR="$root/target-pr2-matter" cargo build --release --features board-pr2,mqtt,advanced,ota-store,catalog-fetch,matter-bridge ${cargo_args[@]+"${cargo_args[@]}"}
  save_sdkconfig "$root/target-pr2-matter" zrh-pr2-matter zrh-pr2-matter
fi
if [ "$layout" = safeboot-pr2 ]; then
  cd "$root/firmware/safeboot"
  env -u ESP_IDF_SDKCONFIG_DEFAULTS CARGO_TARGET_DIR="$root/target-safeboot-pr2" cargo build --release --features board-pr2 ${cargo_args[@]+"${cargo_args[@]}"}
  save_sdkconfig "$root/target-safeboot-pr2" zrh-safeboot zrh-safeboot-pr2
fi
if [ "$layout" = safeboot-s3mg21 ]; then
  cd "$root/firmware/safeboot"
  ESP_IDF_SDKCONFIG_DEFAULTS="firmware/safeboot/sdkconfig.defaults;firmware/safeboot/sdkconfig.s3mg21" \
    CARGO_TARGET_DIR="$root/target-safeboot-s3mg21" cargo build --release --features board-s3mg21 ${cargo_args[@]+"${cargo_args[@]}"}
  save_sdkconfig "$root/target-safeboot-s3mg21" zrh-safeboot zrh-safeboot-s3mg21
fi
if [ "$layout" = safeboot-s3mg21-usj ]; then
  cd "$root/firmware/safeboot"
  env -u ESP_IDF_SDKCONFIG_DEFAULTS CARGO_TARGET_DIR="$root/target-safeboot-s3mg21-usj" cargo build --release --features board-s3mg21-usj ${cargo_args[@]+"${cargo_args[@]}"}
  save_sdkconfig "$root/target-safeboot-s3mg21-usj" zrh-safeboot zrh-safeboot-s3mg21-usj
fi
if [ "$layout" = safeboot-mp10 ]; then
  cd "$root/firmware/safeboot"
  env -u ESP_IDF_SDKCONFIG_DEFAULTS CARGO_TARGET_DIR="$root/target-safeboot-mp10" cargo build --release --features board-mp10 ${cargo_args[@]+"${cargo_args[@]}"}
  save_sdkconfig "$root/target-safeboot-mp10" zrh-safeboot zrh-safeboot-mp10
fi
