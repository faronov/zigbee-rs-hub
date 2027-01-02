#!/usr/bin/env bash
# The CI job `linux-cross` (.github/workflows/ci.yml): zigbee-rs-hub for Linux $ARCH (static binary, run under QEMU),
# one run per architecture (ARCH: aarch64, armv6, armv7, mips, mipsel).
# ci.yml runs each step (tools/ci/linux-cross.sh <step>), and so does the local pre-push check (docs/ci.md).
. "$(dirname "$0")/lib.sh"

step_static_musl_binary() {
  : "${ARCH:?aarch64, armv6, armv7, mips or mipsel}"
  need_zigbuild
  tools/build-linux.sh "$ARCH" dist/zigbee-rs-hub
  file dist/zigbee-rs-hub
}

step_smoke_qemu() {
  : "${ARCH:?aarch64, armv6, armv7, mips or mipsel}"
  case "$ARCH" in mips*) skip_step "MIPS: mips-start-stop" ;; esac
  need_linux "(QEMU's binfmt handlers)"
  # QEMU's default ARM CPU also runs ARMv7 instructions, unlike a Pi Zero.
  if [ "$ARCH" = armv6 ]; then export QEMU_CPU=arm1176; fi
  ZRH_SMOKE_ARCH="$ARCH" ZRH_SMOKE_BIN="$PWD/dist/zigbee-rs-hub" cargo test -p zigbee-rs-hub --test smoke
}

step_mips_start_stop() {
  : "${ARCH:?aarch64, armv6, armv7, mips or mipsel}"
  case "$ARCH" in mips*) ;; *) skip_step "not MIPS: smoke-qemu" ;; esac
  need_linux "(qemu-user from apt)"
  set -euo pipefail
  sudo apt-get update -q && sudo apt-get install -qy qemu-user >/dev/null
  q="qemu-$ARCH"
  "$q" dist/zigbee-rs-hub --version
  # Without the Matter bridge: its thread lists the interfaces (getifaddrs, rtnetlink), and
  # qemu-user passes the runner kernel's newer link attributes to a big-endian guest
  # unconverted ("Unknown host QEMU_IFLA type"), so musl reads swapped lengths and the
  # binary faults at random (#383; mipsel, armv7, aarch64 and real MIPS hardware unaffected).
  "$q" dist/zigbee-rs-hub --radio tcp://127.0.0.1:9 --backend ezsp --data-dir target/qemu-data --listen 127.0.0.1:18080 --matter false &
  pid=$!
  for _ in $(seq 120); do curl -sf -o /dev/null http://127.0.0.1:18080/ && break; sleep 0.5; done
  if ! curl -sf -o /dev/null http://127.0.0.1:18080/; then
    # Where it stopped: its last system calls.
    timeout 20 "$q" -strace dist/zigbee-rs-hub --radio tcp://127.0.0.1:9 --backend ezsp --data-dir target/qemu-data2 --listen 127.0.0.1:18081 2>&1 | tail -60 || true
    exit 1
  fi
  test -s target/qemu-data/token
  kill -TERM "$pid"
  wait "$pid"
}

ci_main "$@"
