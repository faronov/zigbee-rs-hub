#!/usr/bin/env bash
# The Matter bridge's end-to-end tests on rs-matter's own Interaction
# Model test harness: reads (values, PartsLists, every attribute of every
# bridged cluster) and commands (On/Off, Level) as a controller sends them,
# through rs-matter's IM engine, to the hub's device engine.
#
# The harness is rs-matter's (tests/common, Apache-2.0) at the tag
# crates/hub-matter pins; fetched here, not kept in this repository.
#
#   tools/matter-e2e/run.sh [cargo test args]
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
tag=v0.5.1
if [ "$(git -C "$here/rs-matter" describe --tags 2>/dev/null)" != "$tag" ]; then
  rm -rf "$here/rs-matter" "$here/Cargo.lock"
  git clone -q --depth 1 --branch "$tag" https://github.com/project-chip/rs-matter.git "$here/rs-matter"
fi
# The workspace's versions (rs-matter's dependencies as the firmware has them).
[ -f "$here/Cargo.lock" ] || cp "$here/../../Cargo.lock" "$here/Cargo.lock"
cd "$here"
cargo test "$@"
# Every attribute of each bridged cluster reads without an error status
# (endpoint 2: a weather sensor with a battery; 3: a colour temperature light).
for pair in 2:1d 2:2f 2:39 2:402 2:405 3:6 3:8 3:1d 3:39 3:300; do
  ep=$(cut -d: -f1 <<<"$pair")
  cl=$(cut -d: -f2 <<<"$pair")
  out=$(EP=$ep CL=$cl RUST_LOG=warn cargo test -q --test bridge_e2e every_attribute -- --ignored --nocapture 2>&1 || true)
  if grep -q 'Error reading attribute' <<<"$out" || grep -q '^+            0: {' <<<"$out"; then
    echo "endpoint $ep cluster 0x$cl: an attribute read failed"
    tail -40 <<<"$out"
    exit 1
  fi
  echo "endpoint $ep cluster 0x$cl: $(grep -cE '^\+                    4: U' <<<"$out") attributes read"
done
# The same for the rare device types (`zoo`: 2 thermostat, 3 cover, 4 lock,
# 5 fan, 6 metering plug, 7 smoke alarm, 8 air quality, 9 a remote button).
for pair in 2:201 3:102 4:101 5:202 6:6 6:90 6:91 6:9c 7:5c 8:5b 8:40d 8:42a 9:3b 9:40 9:1d; do
  ep=$(cut -d: -f1 <<<"$pair")
  cl=$(cut -d: -f2 <<<"$pair")
  out=$(ZOO=1 EP=$ep CL=$cl RUST_LOG=warn cargo test -q --test bridge_e2e every_attribute -- --ignored --nocapture 2>&1 || true)
  if grep -q 'Error reading attribute' <<<"$out" || grep -q '^+            0: {' <<<"$out"; then
    echo "zoo endpoint $ep cluster 0x$cl: an attribute read failed"
    tail -40 <<<"$out"
    exit 1
  fi
  echo "zoo endpoint $ep cluster 0x$cl: $(grep -cE '^\+                    4: U' <<<"$out") attributes read"
done
