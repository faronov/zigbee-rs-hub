#!/usr/bin/env bash
# Save the effective ESP-IDF configuration of the image just built, for
# the CI artifacts that tools/firmware-artifact-diff.py compares (RFC 0001:
# changes to sdkconfig files must leave each image's effective sdkconfig
# unchanged, or show what they change).
#
#   tools/save-sdkconfig.sh TARGET_DIR FIRMWARE NAME
#
# TARGET_DIR: the cargo target dir of the build (target, target-pr2, ...).
# FIRMWARE: the image's app-version prefix (CONFIG_APP_PROJECT_VER is
#   "FIRMWARE-<version>": tbr-hub, zrh-pr2, zrh-safeboot, ...).
# NAME: the saved file's name: target/sdkconfig/NAME.sdkconfig.
#
# ESP-IDF writes the sdkconfig it generated from the defaults files into
# esp-idf-sys's out dir; a target dir can hold several (other features,
# other chips, other images). The newest whose app version is FIRMWARE's
# is the build's: esp-idf-sys configures ESP-IDF again whenever its
# defaults files or ESP_IDF_SDKCONFIG_DEFAULTS change.
set -euo pipefail
if [ $# -ne 3 ]; then
  echo "usage: $0 TARGET_DIR FIRMWARE NAME" >&2
  exit 2
fi
root=$(cd "$(dirname "$0")/.." && pwd)
target=$1 firmware=$2 name=$3
case "$target" in /*) ;; *) target="$root/$target" ;; esac
found=
# Newest first; the paths have no spaces (cargo's own layout).
for cfg in $(ls -t "$target"/*/release/build/esp-idf-sys-*/out/sdkconfig 2>/dev/null); do
  if grep -Eq "^CONFIG_APP_PROJECT_VER=\"$firmware-[0-9]" "$cfg"; then
    found=$cfg
    break
  fi
done
if [ -z "$found" ]; then
  echo "error: no effective sdkconfig of $firmware under $target" >&2
  exit 1
fi
mkdir -p "$root/target/sdkconfig"
cp "$found" "$root/target/sdkconfig/$name.sdkconfig"
echo "saved $name.sdkconfig (${found#"$root"/})"
