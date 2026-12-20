#!/usr/bin/env bash
# The self-hosted build host's cache, pruned (docs/ci.md, "The self-hosted
# build host"): run hourly by zrh-ci-prune.timer (host-setup.sh installs it).
# Removes a job's build trees ($ZRH_CI_CACHE/<runner>/jobs/<job>) unused for
# ZRH_CI_CACHE_DAYS (14) days, then the least recently used ones until the
# cache is under ZRH_CI_CACHE_MAX_GB (200). A tree a job holds (its lock) is
# skipped; one a job has moved into its workspace is not here. ccache keeps
# itself under its own limit; the runners' homes and ESP-IDF stay.
set -euo pipefail
cache="${ZRH_CI_CACHE:-$HOME/ci-cache}"
days="${ZRH_CI_CACHE_DAYS:-14}"
max_kb=$(( ${ZRH_CI_CACHE_MAX_GB:-200} * 1024 * 1024 ))
[ -d "$cache" ] || exit 0

remove() {  # a job's build trees, unless a job holds them
  ( flock -n 9 || { echo "busy: $1"; exit 0; }; rm -rf "$1"; echo "removed $1" ) 9>"$1.lock"
}

for d in "$cache"/*/jobs/*/; do
  d=${d%/}
  [ -d "$d" ] || continue
  if [ -z "$(find "$d" -maxdepth 1 -name .last-used -mtime "-$days" 2>/dev/null)" ]; then
    remove "$d"
  fi
done

if command -v ccache >/dev/null && [ -d "$cache/ccache" ]; then
  CCACHE_DIR="$cache/ccache" ccache --max-size "${ZRH_CI_CCACHE_MAX:-20G}" >/dev/null
  CCACHE_DIR="$cache/ccache" ccache --cleanup >/dev/null
fi

total=$(du -sk "$cache" | cut -f1)
echo "cache $cache: $((total / 1024 / 1024)) GB (limit $((max_kb / 1024 / 1024)) GB)"
# Least recently used first.
while [ "$total" -gt "$max_kb" ]; do
  oldest=$(find "$cache"/*/jobs -mindepth 2 -maxdepth 2 -name .last-used -printf '%T@ %h\n' 2>/dev/null | sort -n | head -1 | cut -d' ' -f2-)
  if [ -z "$oldest" ]; then
    echo "over the limit with no build trees left to remove (homes, ESP-IDF, ccache)"
    break
  fi
  size=$(du -sk "$oldest" | cut -f1)
  before=$total
  remove "$oldest"
  [ -d "$oldest" ] || total=$((total - size))
  [ "$total" -lt "$before" ] || break
done
