#!/usr/bin/env bash
# CI: runs a firmware build command and runs it again, up to twice, when it
# failed on a download rather than on the code. GitHub's release downloads
# fail now and then: esp-idf-sys's build script installs ESP-IDF's tools
# (idf_tools.py: ninja, esp-rom-elfs, the toolchains) from them, and
# idf_tools.py's own immediate retries fail alike ("HTTP Error 618:
# jwt:expired"). Before each retry: the partial downloads (.embuild/**/*.tmp)
# are removed, a pause (30 s, then 60 s), and idf_tools.py downloads from
# Espressif's mirror of the same GitHub assets (IDF_GITHUB_ASSETS; it checks
# each archive's size and SHA-256 from tools.json). Any other failure, a
# compile error among them, ends it at once with the command's status.
#   tools/ci-retry-download.sh <command> [args...]
set -uo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
retries=${CI_DOWNLOAD_RETRIES:-2}
delay=${CI_DOWNLOAD_RETRY_DELAY:-30}
# What failed downloads print (idf_tools.py, git, unzip, cargo); none of it
# comes from a compiler.
signature="Download failure|jwt:expired|Failed to download|retry count has expired"
signature+="|End-of-central-directory signature not found|unable to access 'https://"
signature+="|Could not resolve host|RPC failed|early EOF|failed to download from"

logdir="${RUNNER_TEMP:-$root/target}"
mkdir -p "$logdir"
log=$(mktemp "$logdir/ci-retry-download.XXXXXX")
trap 'rm -f "$log"' EXIT

attempt=0
while :; do
  "$@" 2>&1 | tee "$log"
  status=${PIPESTATUS[0]}
  [ "$status" -eq 0 ] && exit 0
  match=$(grep -Eo -m1 "$signature" "$log" | head -1)
  if [ -z "$match" ]; then exit "$status"; fi
  if [ "$attempt" -ge "$retries" ]; then
    echo "::error::$*: failed on a download ($match) after $retries retries"
    exit "$status"
  fi
  attempt=$((attempt + 1))
  echo "::warning::$*: failed on a download ($match): retry $attempt of $retries in ${delay}s, ESP-IDF's tools from Espressif's mirror"
  # The root workspace's ESP-IDF and a firmware crate's own (firmware/s31hub).
  for d in "$root/.embuild" "$root"/firmware/*/.embuild; do
    if [ -d "$d" ]; then find "$d" -name '*.tmp' -type f -print -delete; fi
  done
  export IDF_GITHUB_ASSETS=dl.espressif.com/github_assets
  sleep "$delay"
  delay=$((delay * 2))
done
