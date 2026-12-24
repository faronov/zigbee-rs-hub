#!/usr/bin/env bash
# Builds one group of the release's images (hub-release.yml's matrix job
# `images`, one job per group):
#
#   tools/release-group.sh GROUP
#
# The groups and what each hands to the packaging are
# tools/release-inputs.py's GROUPS; `release-inputs.py groups` lists them.
# Each group builds in a fresh checkout, into the target dirs
# tools/release-images.py reads (boards/generated/images.json). Together the
# groups run every build once, with the same commands and target dirs in one
# job after another or side by side: the images are the same
# (docs/ci.md, "The release's build jobs").
#
# SOURCE_DATE_EPOCH: the commit's time, set by the workflow.
# tools/ci-retry-download.sh: a build that failed on a download (not on the
# code) runs again.
set -euo pipefail
cd "$(dirname "$0")/.."
GITHUB_WORKSPACE="${GITHUB_WORKSPACE:-$PWD}"

# ESP-IDF's C sources through ccache for the S3 images, as in ci.yml: a group
# that builds ESP-IDF for more than one image. The same objects, sooner.
use_ccache() {
  export CMAKE_C_COMPILER_LAUNCHER=ccache CMAKE_CXX_COMPILER_LAUNCHER=ccache
}

case "${1:-}" in
  # The Thread BR board's tbr-hub. Every size includes MQTT (4 MB: mqtt-lite, no remote radio) and
  # Zigbee device OTA; only 8 MB enables advanced, the OTA image store and the 0.4.x JSON reader
  # (json-migration); the 8 MB developer edition (devtools) has the feature dev. Quad and octal PSRAM
  # (N4R8/N8R8/N16R8): ESP-IDF fixes the mode at build time; the 4 MB images are without the core dump
  # writer (firmware/hub/sdkconfig.4mb: their table has no coredump partition).
  tbr-8mb)
    use_ccache
    tools/ci-retry-download.sh tools/build-hub-firmware.sh --psram quad --layout 8mb --locked
    tools/ci-retry-download.sh tools/build-hub-firmware.sh --psram quad --layout devtools --locked
    ;;
  tbr-8mb-opi)
    use_ccache
    tools/ci-retry-download.sh tools/build-hub-firmware.sh --psram octal --layout 8mb --locked
    tools/ci-retry-download.sh tools/build-hub-firmware.sh --psram octal --layout devtools --locked
    ;;
  # The 4 MB quad build's bootloader is every Thread BR image's (`bootloader_from` in the registry).
  tbr-4mb)
    use_ccache
    tools/ci-retry-download.sh tools/build-hub-firmware.sh --psram quad --layout 4mb --locked
    ;;
  tbr-4mb-opi)
    use_ccache
    tools/ci-retry-download.sh tools/build-hub-firmware.sh --psram octal --layout 4mb --locked
    ;;
  # tbr-bridge, and the updater (zrh-safeboot: one image for every Thread BR layout) in target-safeboot/.
  tbr-bridge)
    use_ccache
    (cd firmware/bridge && ../../tools/ci-retry-download.sh cargo build --release --locked)
    tools/ci-retry-download.sh tools/build-hub-firmware.sh --layout safeboot --locked
    ;;
  # The SONOFF Dongle Max (classic ESP32).
  donglem)
    elf=xtensa-esp32-espidf/release/zrh-donglem
    if grep -Eq '^dev[[:space:]]*=' firmware/donglem/Cargo.toml; then
      # The developer edition first, kept in target-devtools/ (release-images.py reads it there).
      (cd firmware/donglem && ../../tools/ci-retry-download.sh cargo build --release --locked --features dev)
      mkdir -p "target-devtools/$(dirname "$elf")"
      cp "target/$elf" "target-devtools/$elf"
    fi
    (cd firmware/donglem && ../../tools/ci-retry-download.sh cargo build --release --locked)
    ;;
  # The lite edition (HMG-01 Plus, 4 MB classic ESP32 without PSRAM; untested on hardware): one image per
  # radio firmware, in target-lite/, and their updater for the classic ESP32 (target-safeboot/).
  lite)
    (cd firmware/lite && CARGO_TARGET_DIR="$GITHUB_WORKSPACE/target-lite" ../../tools/ci-retry-download.sh cargo build --release --locked)
    (cd firmware/lite-znp && CARGO_TARGET_DIR="$GITHUB_WORKSPACE/target-lite" ../../tools/ci-retry-download.sh cargo build --release --locked)
    tools/ci-retry-download.sh tools/build-hub-firmware.sh --layout safeboot-lite --locked
    ;;
  # The AVATTO GW90-TI (field-tested): the lite edition's ZNP image on the 16 MB safeboot table, in
  # target-gw90/ (another sdkconfig), and its updater (feature board-gw90), stashed in target-safeboot-gw90/.
  gw90)
    (cd firmware/gw90 && CARGO_TARGET_DIR="$GITHUB_WORKSPACE/target-gw90" ../../tools/ci-retry-download.sh cargo build --release --locked)
    tools/ci-retry-download.sh tools/build-hub-firmware.sh --layout safeboot-gw90 --locked
    ;;
  # The eWeLink ZB-GW03 (field-tested): the lite edition's EZSP image, in target-gw03/ (another sdkconfig),
  # and its updater (feature board-gw03), stashed in target-safeboot-gw03/.
  gw03)
    (cd firmware/gw03 && CARGO_TARGET_DIR="$GITHUB_WORKSPACE/target-gw03" ../../tools/ci-retry-download.sh cargo build --release --locked)
    tools/ci-retry-download.sh tools/build-hub-firmware.sh --layout safeboot-gw03 --locked
    ;;
  # The Egony S3-MG21 (untested on hardware): the gateway firmware with the EZSP backend for its ESP32-S3
  # (quad PSRAM), in target-s3mg21/, and its updater (feature board-s3mg21, its console on UART0) in
  # target-safeboot-s3mg21/.
  s3mg21)
    use_ccache
    (cd firmware/s3mg21 && CARGO_TARGET_DIR="$GITHUB_WORKSPACE/target-s3mg21" ../../tools/ci-retry-download.sh cargo build --release --locked)
    tools/ci-retry-download.sh tools/build-hub-firmware.sh --layout safeboot-s3mg21 --locked
    ;;
  # zrh-s3-mg21-usj for the S3-MG21 on a V5LAN rev1.1S (no CH340C): the console on USB-Serial-JTAG, in
  # target-s3mg21-usj/, and its updater (feature board-s3mg21-usj) in target-safeboot-s3mg21-usj/.
  s3mg21-usj)
    use_ccache
    (cd firmware/s3mg21-usj && CARGO_TARGET_DIR="$GITHUB_WORKSPACE/target-s3mg21-usj" ../../tools/ci-retry-download.sh cargo build --release --locked)
    tools/ci-retry-download.sh tools/build-hub-firmware.sh --layout safeboot-s3mg21-usj --locked
    ;;
  # The SONOFF Dongle-MP10 (untested on hardware): the gateway firmware with the ZNP backend for its
  # ESP32-S3 (octal PSRAM, the CH390 SPI Ethernet), in target-mp10/, and its updater (feature board-mp10,
  # the CH390 too) in target-safeboot-mp10/.
  mp10)
    use_ccache
    (cd firmware/mp10 && CARGO_TARGET_DIR="$GITHUB_WORKSPACE/target-mp10" ../../tools/ci-retry-download.sh cargo build --release --locked)
    tools/ci-retry-download.sh tools/build-hub-firmware.sh --layout safeboot-mp10 --locked
    ;;
  # The SONOFF Zigbee Bridge Pro (field-tested): the lite edition's ZNP image with PSRAM support, in
  # target-zbbp/ (another sdkconfig), and its updater (Wi-Fi only, feature board-zbbp), stashed in
  # target-safeboot-zbbp/.
  zbbp)
    (cd firmware/zbbp && CARGO_TARGET_DIR="$GITHUB_WORKSPACE/target-zbbp" ../../tools/ci-retry-download.sh cargo build --release --locked)
    tools/ci-retry-download.sh tools/build-hub-firmware.sh --layout safeboot-zbbp --locked
    ;;
  # The SONOFF ZBBridge-PR2: tbr-hub with the feature board-pr2 (octal PSRAM, firmware/hub/sdkconfig.pr2:
  # app version zrh-pr2-<version>, 16 MB, no core dump writer) in target-pr2/, and its updater (feature
  # board-pr2) in target-safeboot-pr2/.
  pr2)
    use_ccache
    tools/ci-retry-download.sh tools/build-hub-firmware.sh --layout pr2 --locked
    tools/ci-retry-download.sh tools/build-hub-firmware.sh --layout safeboot-pr2 --locked
    ;;
  # zrh-pr2-matter (experimental): zrh-pr2 with the feature matter-bridge (firmware/hub/sdkconfig.matter
  # after sdkconfig.pr2: IPv6, app version zrh-pr2-matter-<version>) in target-pr2-matter/, on zrh-pr2's
  # updater.
  pr2-matter)
    use_ccache
    tools/ci-retry-download.sh tools/build-hub-firmware.sh --layout pr2-matter --locked
    ;;
  *)
    echo "usage: $0 GROUP (tools/release-inputs.py groups)" >&2
    exit 2
    ;;
esac
